//! Pairing and the encrypted channel.
//!
//! The builder connects and both sides run SPAKE2 with the code the client shows. Neither sends the
//! code, and what crosses the network says nothing that would let anyone test guesses at it away from
//! the client: each guess takes a connection, and the client gives a code only a few. The key SPAKE2
//! agrees is stretched with HKDF-SHA256 over both sides' messages into one key for each direction.
//! Each side then proves it has the key before anything else is said.
//!
//! After that, each message is sealed with ChaCha20-Poly1305 under its direction's key, with a
//! counter as its nonce, so a message cannot be changed, replayed, reordered, or sent back the other
//! way without the other side refusing it.

use std::io::{self, Read, Write};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2_0_10::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::{LinkError, Result};

const HELLO: &[u8] = b"WAMLINK1";
const BUILDER_IDENTITY: &[u8] = b"winappmigrator-builder";
const CLIENT_IDENTITY: &[u8] = b"winappmigrator-client";
const BUILDER_CONFIRMS: &[u8] = b"builder has the key";
const CLIENT_CONFIRMS: &[u8] = b"client has the key";
const TO_CLIENT_INFO: &[u8] = b"winappmigrator-link builder to client";
const TO_BUILDER_INFO: &[u8] = b"winappmigrator-link client to builder";
/// A SPAKE2 message on Ed25519 is 33 bytes. Nothing in the clear is longer than this.
const MAX_PLAIN: usize = 64;
/// The most a sealed message holds: a read of 1 MiB with what describes it.
pub const MAX_MESSAGE: usize = 1024 * 1024 + 64 * 1024;
const TAG_BYTES: usize = 16;

/// What SPAKE2 draws to start: one Ed25519 scalar, from 64 random bytes.
const SPAKE2_DRAWS: usize = 64;

/// SPAKE2's randomness, taken from Windows before it starts, so that Windows giving none is an
/// error here rather than a panic inside SPAKE2, and wiped when it has been used. It comes through
/// `getrandom` 0.3, which on Windows 7 asks `RtlGenRandom` in `advapi32.dll`, one of the DLLs Windows
/// only ever loads from System32. SPAKE2's own would come through `getrandom` 0.2, which imports
/// `bcrypt.dll` by name. That one is not, and Windows 7 ignores `/DEPENDENTLOADFLAG`, so a
/// `bcrypt.dll` put beside the client on a USB drive would be loaded into it, elevated.
struct Drawn {
    bytes: [u8; SPAKE2_DRAWS],
    used: usize,
}

impl Drawn {
    fn from_windows() -> Result<Self> {
        let mut bytes = [0_u8; SPAKE2_DRAWS];
        getrandom::fill(&mut bytes).map_err(|error| {
            LinkError::Io(io::Error::other(format!(
                "Windows gave no randomness to pair with: {error}"
            )))
        })?;
        Ok(Self { bytes, used: 0 })
    }
}

impl rand_core::RngCore for Drawn {
    fn next_u32(&mut self) -> u32 {
        rand_core::impls::next_u32_via_fill(self)
    }

    fn next_u64(&mut self) -> u64 {
        rand_core::impls::next_u64_via_fill(self)
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        let from_drawn = dest.len().min(SPAKE2_DRAWS - self.used);
        let (drawn, rest) = dest.split_at_mut(from_drawn);
        drawn.copy_from_slice(&self.bytes[self.used..self.used + from_drawn]);
        self.used += from_drawn;
        // Only if SPAKE2 ever draws more than it does: then as `rand_core`'s own `OsRng` would,
        // since there is nothing safe to go on with.
        if !rest.is_empty()
            && let Err(error) = getrandom::fill(rest)
        {
            panic!("Windows gave no randomness to pair with: {error}");
        }
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> std::result::Result<(), rand_core::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

impl rand_core::CryptoRng for Drawn {}

impl Drop for Drawn {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.bytes);
    }
}

/// Which end of the link this is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Builder,
    Client,
}

/// A link both sides hold the keys of.
pub struct SecureChannel<S> {
    stream: S,
    sealing: ChaCha20Poly1305,
    opening: ChaCha20Poly1305,
    sent: u64,
    received: u64,
}

/// Pair as the builder, with the code the person read off the old PC.
pub fn pair_as_builder<S: Read + Write>(mut stream: S, code: &str) -> Result<SecureChannel<S>> {
    let digits = validated_code(code)?;
    let (state, outbound) = Spake2::<Ed25519Group>::start_a_with_rng(
        &Password::new(digits.as_bytes()),
        &Identity::new(BUILDER_IDENTITY),
        &Identity::new(CLIENT_IDENTITY),
        Drawn::from_windows()?,
    );
    drop(digits);
    write_plain(&mut stream, HELLO)?;
    write_plain(&mut stream, &outbound)?;
    let inbound = read_plain(&mut stream).map_err(closed_means_wrong_code)?;
    let mut key = state
        .finish(&inbound)
        .map_err(|_| LinkError::Protocol("its pairing message was not one".to_owned()))?;
    let channel = SecureChannel::new(stream, &key, Side::Builder, &outbound, &inbound);
    zeroize::Zeroize::zeroize(&mut key);
    let mut channel = channel?;
    channel.send(BUILDER_CONFIRMS)?;
    match channel.receive_at_most(CLIENT_CONFIRMS.len()) {
        Ok(confirmed) if confirmed == CLIENT_CONFIRMS => Ok(channel),
        Ok(_) => Err(LinkError::Protocol("it did not confirm the key".to_owned())),
        Err(LinkError::Tampered | LinkError::Closed) => Err(LinkError::WrongCode),
        Err(LinkError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
            Err(LinkError::WrongCode)
        }
        Err(other) => Err(other),
    }
}

/// Pair as the client, with the code it is showing. [`LinkError::WrongCode`] means the builder
/// did not have it.
pub fn pair_as_client<S: Read + Write>(mut stream: S, code: &str) -> Result<SecureChannel<S>> {
    let digits = validated_code(code)?;
    if read_plain(&mut stream)? != HELLO {
        return Err(LinkError::Protocol(
            "it is not a WinAppMigrator builder of this version".to_owned(),
        ));
    }
    let inbound = read_plain(&mut stream)?;
    let (state, outbound) = Spake2::<Ed25519Group>::start_b_with_rng(
        &Password::new(digits.as_bytes()),
        &Identity::new(BUILDER_IDENTITY),
        &Identity::new(CLIENT_IDENTITY),
        Drawn::from_windows()?,
    );
    drop(digits);
    write_plain(&mut stream, &outbound)?;
    let mut key = state
        .finish(&inbound)
        .map_err(|_| LinkError::Protocol("its pairing message was not one".to_owned()))?;
    let channel = SecureChannel::new(stream, &key, Side::Client, &inbound, &outbound);
    zeroize::Zeroize::zeroize(&mut key);
    let mut channel = channel?;
    match channel.receive_at_most(BUILDER_CONFIRMS.len()) {
        Ok(confirmed) if confirmed == BUILDER_CONFIRMS => {}
        Ok(_) => return Err(LinkError::Protocol("it did not confirm the key".to_owned())),
        Err(LinkError::Tampered) => return Err(LinkError::WrongCode),
        Err(other) => return Err(other),
    }
    channel.send(CLIENT_CONFIRMS)?;
    Ok(channel)
}

/// Only the digits of a code count, so `123 456` and `123-456` are the same code.
fn code_bytes(code: &str) -> zeroize::Zeroizing<String> {
    zeroize::Zeroizing::new(code.chars().filter(char::is_ascii_digit).collect())
}

fn validated_code(code: &str) -> Result<zeroize::Zeroizing<String>> {
    let digits = code_bytes(code);
    if digits.len() != crate::CODE_DIGITS {
        return Err(LinkError::WrongCode);
    }
    Ok(digits)
}

fn closed_means_wrong_code(error: LinkError) -> LinkError {
    match error {
        LinkError::Io(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            LinkError::WrongCode
        }
        other => other,
    }
}

impl<S: Read + Write> SecureChannel<S> {
    /// `from_builder` and `from_client` are the two SPAKE2 messages, which tie the keys to this
    /// pairing alone.
    fn new(
        stream: S,
        key: &[u8],
        side: Side,
        from_builder: &[u8],
        from_client: &[u8],
    ) -> Result<Self> {
        let mut transcript = Sha256::new();
        transcript.update(from_builder);
        transcript.update(from_client);
        let salt = transcript.finalize();
        let expand = Hkdf::<Sha256>::new(Some(&salt), key);
        let derive = |info: &[u8]| -> Result<ChaCha20Poly1305> {
            let mut okm = Key::default();
            expand.expand(info, &mut okm).map_err(|_| {
                LinkError::Protocol("a direction key could not be derived".to_owned())
            })?;
            let cipher = ChaCha20Poly1305::new(&okm);
            zeroize::Zeroize::zeroize(okm.as_mut_slice());
            Ok(cipher)
        };
        let (sealing, opening) = match side {
            Side::Builder => (derive(TO_CLIENT_INFO)?, derive(TO_BUILDER_INFO)?),
            Side::Client => (derive(TO_BUILDER_INFO)?, derive(TO_CLIENT_INFO)?),
        };
        Ok(Self {
            stream,
            sealing,
            opening,
            sent: 0,
            received: 0,
        })
    }

    /// Seal and send one message.
    pub fn send(&mut self, message: &[u8]) -> Result<()> {
        if message.len() > MAX_MESSAGE {
            return Err(LinkError::Protocol("a message was too long".to_owned()));
        }
        let nonce = nonce_of(self.sent)?;
        let sealed = self
            .sealing
            .encrypt(&nonce, message)
            .map_err(|_| LinkError::Protocol("a message could not be sealed".to_owned()))?;
        self.sent += 1;
        let length = u32::try_from(sealed.len())
            .map_err(|_| LinkError::Protocol("a message was too long".to_owned()))?;
        // In one write: a short write and then the rest waits on TCP's delayed acknowledgement, which
        // made each request take a fifth of a second.
        let mut frame = Vec::with_capacity(4 + sealed.len());
        frame.extend_from_slice(&length.to_be_bytes());
        frame.extend_from_slice(&sealed);
        self.stream.write_all(&frame)?;
        self.stream.flush()?;
        Ok(())
    }

    /// Receive and open one message.
    pub fn receive(&mut self) -> Result<Vec<u8>> {
        self.receive_at_most(MAX_MESSAGE)
    }

    /// Receive and open one message no longer than `max_plain` plaintext bytes.
    fn receive_at_most(&mut self, max_plain: usize) -> Result<Vec<u8>> {
        let mut length = [0_u8; 4];
        if let Err(error) = self.stream.read_exact(&mut length) {
            return Err(if error.kind() == io::ErrorKind::UnexpectedEof {
                LinkError::Closed
            } else {
                LinkError::Io(error)
            });
        }
        let length = u32::from_be_bytes(length) as usize;
        let ceiling = max_plain.min(MAX_MESSAGE) + TAG_BYTES;
        if !(TAG_BYTES..=ceiling).contains(&length) {
            return Err(LinkError::Tampered);
        }
        let mut sealed = vec![0_u8; length];
        self.stream.read_exact(&mut sealed)?;
        let nonce = nonce_of(self.received)?;
        let opened = self
            .opening
            .decrypt(&nonce, sealed.as_slice())
            .map_err(|_| LinkError::Tampered)?;
        self.received += 1;
        Ok(opened)
    }

    /// The connection under the link, for setting how long it waits.
    pub fn stream(&self) -> &S {
        &self.stream
    }

    /// Swap the underlying transport wrapper while keeping the channel's keys and counters.
    pub fn map_stream<T>(self, map: impl FnOnce(S) -> T) -> SecureChannel<T> {
        SecureChannel {
            stream: map(self.stream),
            sealing: self.sealing,
            opening: self.opening,
            sent: self.sent,
            received: self.received,
        }
    }
}

/// The nonce of the `count`th message one way: 4 zero bytes and the count. A key is only ever used
/// for one direction of one pairing, so no nonce is used twice.
fn nonce_of(count: u64) -> Result<Nonce> {
    if count == u64::MAX {
        return Err(LinkError::Protocol(
            "the link has sent all it can".to_owned(),
        ));
    }
    let wide = (u128::from(count) << 32).to_le_bytes();
    let bytes: [u8; 12] = std::array::from_fn(|index| wide[index]);
    Ok(Nonce::from(bytes))
}

fn write_plain(stream: &mut impl Write, bytes: &[u8]) -> Result<()> {
    let length = u8::try_from(bytes.len())
        .map_err(|_| LinkError::Protocol("a pairing message was too long".to_owned()))?;
    let mut message = Vec::with_capacity(1 + bytes.len());
    message.push(length);
    message.extend_from_slice(bytes);
    stream.write_all(&message)?;
    stream.flush()?;
    Ok(())
}

fn read_plain(stream: &mut impl Read) -> Result<Vec<u8>> {
    let mut length = [0_u8; 1];
    stream.read_exact(&mut length)?;
    let length = usize::from(length[0]);
    if length > MAX_PLAIN {
        return Err(LinkError::Protocol(
            "a pairing message was too long".to_owned(),
        ));
    }
    let mut bytes = vec![0_u8; length];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    fn pair(builder_code: &str, client_code: &str) -> (Result<()>, Result<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(LinkError::Io);
        let Ok(listener) = listener else {
            return (Err(LinkError::Closed), Err(LinkError::Closed));
        };
        let Ok(address) = listener.local_addr() else {
            return (Err(LinkError::Closed), Err(LinkError::Closed));
        };
        let client_code = client_code.to_owned();
        let client = thread::spawn(move || -> Result<()> {
            let (stream, _) = listener.accept()?;
            let mut channel = pair_as_client(stream, &client_code)?;
            let asked = channel.receive()?;
            channel.send(&[asked.as_slice(), b" back"].concat())?;
            Ok(())
        });
        let builder = (|| -> Result<()> {
            let stream = TcpStream::connect(address)?;
            let mut channel = pair_as_builder(stream, builder_code)?;
            channel.send(b"hello")?;
            if channel.receive()? != b"hello back" {
                return Err(LinkError::Protocol("wrong answer".to_owned()));
            }
            Ok(())
        })();
        let client = client
            .join()
            .unwrap_or_else(|_| Err(LinkError::Protocol("the client panicked".to_owned())));
        (builder, client)
    }

    #[test]
    fn the_same_code_pairs_and_messages_go_both_ways() {
        let (builder, client) = pair("482913", "482 913");
        assert!(builder.is_ok(), "{builder:?}");
        assert!(client.is_ok(), "{client:?}");
    }

    #[test]
    fn another_code_pairs_with_nothing() {
        let (builder, client) = pair("482914", "482913");
        assert!(matches!(builder, Err(LinkError::WrongCode)), "{builder:?}");
        assert!(matches!(client, Err(LinkError::WrongCode)), "{client:?}");
    }

    /// One end of a link over memory, as each side writes it.
    struct Pipe {
        input: io::Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl Read for Pipe {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.input.read(buffer)
        }
    }

    impl Write for Pipe {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.output.write(buffer)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn channels() -> (SecureChannel<Pipe>, SecureChannel<Pipe>) {
        let pipe = || Pipe {
            input: io::Cursor::new(Vec::new()),
            output: Vec::new(),
        };
        let key = [7_u8; 32];
        let builder = SecureChannel::new(pipe(), &key, Side::Builder, b"a", b"b")
            .unwrap_or_else(|error| panic!("{error}"));
        let client = SecureChannel::new(pipe(), &key, Side::Client, b"a", b"b")
            .unwrap_or_else(|error| panic!("{error}"));
        (builder, client)
    }

    fn deliver(from: &mut SecureChannel<Pipe>, to: &mut SecureChannel<Pipe>) {
        let written = std::mem::take(&mut from.stream.output);
        to.stream.input = io::Cursor::new(written);
    }

    #[test]
    fn a_changed_replayed_or_reflected_message_is_refused() {
        let (mut builder, mut client) = channels();
        assert!(builder.send(b"read this").is_ok());
        let sealed = builder.stream.output.clone();

        // Changed on the way.
        let mut changed = sealed.clone();
        if let Some(last) = changed.last_mut() {
            *last ^= 1;
        }
        client.stream.input = io::Cursor::new(changed);
        assert!(matches!(client.receive(), Err(LinkError::Tampered)));

        // As sent, it opens, once.
        let (mut builder, mut client) = channels();
        assert!(builder.send(b"read this").is_ok());
        deliver(&mut builder, &mut client);
        assert_eq!(client.receive().ok().as_deref(), Some(&b"read this"[..]));
        client.stream.input = io::Cursor::new(sealed.clone());
        assert!(
            matches!(client.receive(), Err(LinkError::Tampered)),
            "replayed"
        );

        // Sent back the way it came.
        let (mut builder, _) = channels();
        builder.stream.input = io::Cursor::new(sealed);
        assert!(
            matches!(builder.receive(), Err(LinkError::Tampered)),
            "reflected"
        );
    }

    #[test]
    fn a_length_past_what_a_message_can_be_is_refused_before_it_is_read() {
        let (_, mut client) = channels();
        client.stream.input = io::Cursor::new(u32::MAX.to_be_bytes().to_vec());
        assert!(matches!(client.receive(), Err(LinkError::Tampered)));
        client.stream.input = io::Cursor::new(Vec::new());
        assert!(matches!(client.receive(), Err(LinkError::Closed)));
    }

    #[test]
    fn only_the_digits_of_a_code_count() {
        assert_eq!(code_bytes("482 913").as_str(), "482913");
        assert_eq!(code_bytes("482-913\r\n").as_str(), "482913");
        assert!(matches!(validated_code(""), Err(LinkError::WrongCode)));
        assert!(matches!(validated_code("12345"), Err(LinkError::WrongCode)));
        assert!(matches!(
            validated_code("1234567"),
            Err(LinkError::WrongCode)
        ));
    }

    #[test]
    fn receive_at_most_refuses_oversized_frame_before_reading() {
        let (_, mut client) = channels();
        let too_big = u32::try_from(BUILDER_CONFIRMS.len() + TAG_BYTES + 1).unwrap_or(u32::MAX);
        client.stream.input = io::Cursor::new(too_big.to_be_bytes().to_vec());
        assert!(matches!(
            client.receive_at_most(BUILDER_CONFIRMS.len()),
            Err(LinkError::Tampered)
        ));
    }

    #[test]
    fn nonce_layout_is_four_zero_bytes_then_little_endian_count() {
        assert_eq!(
            nonce_of(0).ok().as_deref(),
            Some(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0][..])
        );
        assert_eq!(
            nonce_of(1).ok().as_deref(),
            Some(&[0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0][..])
        );
        assert_eq!(
            nonce_of(0x0102_0304_0506_0708).ok().as_deref(),
            Some(&[0, 0, 0, 0, 8, 7, 6, 5, 4, 3, 2, 1][..])
        );
        assert!(matches!(nonce_of(u64::MAX), Err(LinkError::Protocol(_))));
    }
}
