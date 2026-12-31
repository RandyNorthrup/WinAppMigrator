# Security

## Reporting a vulnerability

Please report privately through
[GitHub's security advisories](https://github.com/RandyNorthrup/WinAppMigrator/security/advisories/new)
rather than in a public issue. Include the version and the steps to reproduce it.

### Vulnerability response process

1. **Acknowledgement:** Reports are acknowledged privately within 72 hours (and always within 14 days).
2. **Triage and investigation:** The maintainer reproduces the issue, assesses severity and affected components, and confirms whether a mitigation or code fix is needed.
3. **Fix and verification:** Fixes are developed with automated regression tests in a private GitHub Security Advisory fork/branch and verified against the full CI suite.
4. **Release and disclosure:** A signed patch release is published along with a GitHub Security Advisory (requesting a CVE when warranted) and a summary in [CHANGELOG.md](CHANGELOG.md).
5. **Credit:** Reporters are credited by name or handle in the advisory and release notes for every resolved vulnerability unless they ask to remain anonymous.

For the full threat model, trust boundaries, secure design principles, and CWE mitigations, see [docs/ASSURANCE.md](docs/ASSURANCE.md).

## Which versions get fixes

Only the latest release. There is no support for older ones, and a fix is not backported.

**If you have an installer built by a version before `0.5.0`, treat it as private, and do not post it or pass it on.** With or
without the User Data option, those can hold:

- the name of the PC it was built on, and the account that built it, in what the installer shows and in the files inside it;
- what apps remember in their part of the registry, such as the files and folders 7-Zip last opened, and the hosts PuTTY has
  been to, and any saved sessions;
- the names and paths of data files that were not even going in it;
- a serial typed into a setup, with the License option off, and who an app was registered to;
- all of your `Path`, and what else other variables listed;
- personal shortcuts with their arguments, and what a scheduled task says of who wrote it.

Nothing can take those out of an installer that has already been built. Build it again with `0.5.0` or later if you want one to
share, and see [what still applies](#an-installer-can-contain-secrets).

## Official downloads and forks

The source is public under the MIT license, so anyone may copy it, change it, and build a program of their own from it. That is
what a fork is, and it gets nobody into this one:

- **The official downloads** are on this repository's [releases page](https://github.com/RandyNorthrup/WinAppMigrator/releases),
  which [winappmigrator.com](https://winappmigrator.com/) and WinGet's `RandyNorthrup.WinAppMigrator` also point to. Nothing
  downloaded from anywhere else is from this project, whatever it is called.
- **A fork cannot sign as this project.** The app and WinAppMigrator Client are signed as Randy Northrup by a job that runs only
  in this repository, for a version tag that only the maintainer can push. A build of a fork has no signature, or someone else's.
- **A fork cannot pass the provenance check.** `gh attestation verify <file> --repo RandyNorthrup/WinAppMigrator` succeeds only
  for a file this repository's own release workflow built.
- **A release cannot be changed once it is out.** From the first release after `v0.7.7` on, GitHub locks its files and its tag, for
  the maintainer too.
- **A fork cannot change this repository.** Its pull requests run with no secrets and a token that can only read, and nothing is
  merged except by the maintainer.

**Before you run a copy you were given,** look at its signature, in its file's **Properties**, **Digital Signatures**. The app
and the client say Randy Northrup. If yours does not, take it from the releases page instead. An installer that the app built is
different: those are unsigned unless whoever built one signed it, so ask who made it.

**If someone you do not know asks you to run WinAppMigrator Client and read them the code, do not.** The code lets them read
that PC's files.

If you find a copy that passes itself off as this project, please [report it](#reporting-a-vulnerability).

## What to know before you run an installer

An installer built with WinAppMigrator runs **elevated** and reinstalls what its package
describes: files, registry values, services, drivers, scheduled tasks, shortcuts, firewall rules,
and runtime installers.

**The package is not authenticated.** Its hashes catch damage, and an edit by anyone who does not
also update them, because they travel with it. An installer can only be proven to come from
someone by signing the finished file ([how](docs/signing.md)), and an unsigned one proves nothing:
Windows shows "Unknown publisher" for it.

- **Only run installers you built yourself, or got from someone you trust.** Treat one like any
  other program from that source. Whoever hands you a whole executable needs no bug in this
  project to run anything they like.

What the project does protect against is a package that comes from a hostile or merely odd source
drive through the genuine builder, another program on the same PC changing what the elevated
installer is about to trust, and an honest package reaching too far:

- **The package cannot name just anything.** When restoring, a list of keys no app install should
  write is refused, and so are services, shortcuts, scheduled tasks, and autostart values that run
  anything other than a file the package installs. It cannot install to a system folder or take
  over a service, task, or COM class already on the PC. Which installer runs for a runtime, and how,
  is compiled in, and a file the package brings for that must be signed by Microsoft. If there is no such file, because it
  could not be downloaded when the package was built, winget is used if it is there: its own signature is checked, and what it then
  fetches is winget's to check. What is refused is listed. The lists are
  of what is known to be dangerous, so a package can still do something they do not name. So values it
  writes outside the app's own keys and the kinds on the list show as one row of their own, for a second
  look. What counts as the app's own goes by what the package calls itself, and Windows' own keys never do.
  A package that calls itself Google can write to Google's keys and not be shown doing it, and what is under
  `Software\Classes` goes by the rules for what ties an app into Windows and is not counted.
- **What it says it will do is what it does.** The list a person agrees to and the install go through one
  review, for the location in the box and with the same options, as a value written with a variable can be a file of the
  package at one location and nothing at another. **Install** waits for that list, works it out once more when clicked, and if it
  has changed shows the new one and installs nothing, and so it does if the review an install goes by, after unpacking, says anything
  else. A script is held to the list it printed in the same way. A file from a data folder that is not going back to one can arrive
  under the install location, but nothing is set up to run it. Who a scheduled task runs as is its principal,
  and asking for the highest rights it can have is marked as high rights. What depends on what is on this PC cannot be known until
  the install gets there, such as a service or a driver of that name already being another app's. Those are on the list as asked
  for, are then left alone, and are said to have been.
- **Nothing a package names is connected to before anyone has agreed.** A share in a path, however it is
  written, is told by how it is written, without going there.
- **What ties an app into Windows has rules of its own,** in one place. What makes a class, interface, type
  library, AppID, event source, or ODBC driver or source unusable takes all of it, and a value refused for what it
  says by itself, such as an icon on a share, takes only that value:
  - A COM class's server, a link protocol's command, and what a shell extension loads have to be files the
    package installs. Windows' own only counts as a server from a short list of what hosts a class, by exact name
    and with nothing after it. So `scrobj.dll` and `cmd.exe` do not count, and neither does a share.
  - A file type can run through a program of Windows' only from a short list, such as `wscript.exe` and
    `rundll32.exe`, by its full path, and only if it is handed a file of the package straight away. `cmd.exe /c anything <file>` does
    not count, and what comes after that file goes to it. A value registering any of this cannot start with a network
    path, even for an icon, since Windows opens one just by showing it. One that reaches a share through a variable is
    not caught by that, and it is shown in the list of what is set up.
  - An interface goes through a class of the package, or Windows' marshaler and a type library of the package. An
    AppID cannot run as an account or on another PC. `AppID\<program>` has to be for a file of the package, and not
    one in Windows' own program folders. That is by file name, so a package could ship a file named for
    another app's program, if that app has no such key.
  - `Applications\<program>`, which is what "Open with" goes by, has to be for a file of the package too. A verb
    can only run what its command says: `IsolatedCommand` is held to the same rule, and `CommandStore` is refused.
  - A firewall rule is for one program the package installs, never for all, and cannot override other rules or let
    traffic in through NAT. It is set through `netsh`, and an uninstall takes out a rule of that name, way, program,
    protocol, and ports, if it is still as it was added. One that says something else by now stays, and it says so. A scan
    does not carry a rule with a `TTK` condition or two `App`s, as it would let in more or read as another program's.
  - An event log source is only a new one, whose messages come from files the package installs. Nothing about a log
    itself can be changed, and no source is added to the Security log.
  - An ODBC driver's files have to be the package's, and a source's driver has to be the package's or Windows', with
    what else it loads the package's. ODBC's own settings, including what traces every call, cannot be set. A font is
    only registered by a path the package installs.
  - **A certificate is never added.** `SystemCertificates` stays refused, and the installer names the ones the app
    seemed to rely on for you to decide about.
  - **What the PC already has as something else's stays.** That goes for a protocol, a file type, what opening one does,
    a class in either view or either hive, with or without a server of its own, an interface, a type library, an AppID,
    an event source in any log, a font, a driver, a source, a program name, what "Open with" goes by, a Default apps entry,
    an app's row in Settings, an autostart value, and a firewall rule that says something else. `--force` does not
    change it. The only thing a
    package can then ask for is exactly what is there. So a server copied from this PC does not let in what comes
    beside it, and for these, a value only added to something of someone else's is refused like one that replaces it.
    Any app can add a verb of its own to a type that is another's, as "Git Bash Here" does, if it runs the package's own
    file, and `http` and the like can gain one too, while what opens them now stays.
  - **Being in the install location says nothing by itself.** A package suggests that place, so a package that said its
    home was another app's folder could otherwise call everything of that app's its own. What is on this PC only counts
    as an earlier install there if a record in the admin-only folder says one was, of any app. That goes for services,
    drivers, and tasks too, and a service left out takes what would have gone under its key along.
  - **Replacing a file is limited, and is the exception to all of that.** In the install location, `--force` on a command
    line replaces a file of the same name, and an uninstall puts it back. If that file is a program another app's service
    runs, the next start of that service runs the package's, which no rule above sees. So only use `--force` for a folder
    you know is this app's. Without it, a command line is told what the installer's window is: a folder with files in it is
    not used unless a record says an install was there, whether or not any would be replaced, and the window looks again
    when Install is clicked. Outside the install location, without such a record, no program goes in a folder of a data
    location that was already there, new or replacing, with `--force` or not, and that goes for a license store's files too.
    That is by kind of file, with what a program is told to load by, such as `.exe.config`, among them. If what the package
    sets up would run or rely on a file left alone like that, nothing is installed, since it would run what was already
    there. A data file there is replaced, by the window as well, since restoring a person's data is what that is for. On
    uninstall it comes back, or if the file that replaced it has changed since, goes beside that as `name.before-install`,
    so an uninstall never loses it. A setting can decide what an app runs, so a package could use that to change what
    another app does, and that is not on the list.
- **The rules do not make a package safe.** A package may still run its own files, as a service
  with full rights if it asks to. That is what installing an app is. Before anything happens, the
  installer's window lists the services, drivers, scheduled tasks, autostart entries, shortcuts,
  `Path` changes, shell extensions, menu commands, link protocols, file types, COM classes and
  permissions, firewall rules, event log sources, fonts, ODBC drivers and sources, compatibility settings,
  and Default apps entries it will set up, what it will leave out, and whether it is signed and by whom. Read it.
  Each of them is journaled first, so a rollback and an uninstall take it back out.
- **While it runs,** its staging folder is writable only by administrators, and a drive that cannot
  keep that, such as FAT32 or exFAT, is not used for it. It is made inside the admin-only folder where
  installs keep their records if that is on the install location's drive, so nothing else can ever have opened
  it. For an install on another drive, it goes on that drive if only administrators have the rights to go on
  controlling what is made there, as it is closed just after it is made and a program of the account running
  this must not be able to keep a hold on it from the moment it appears. Otherwise it goes in the admin-only
  folder, then beside the installer or in the system's temp folder if either passes that same test, which they rarely do, and if
  nowhere will do, the install does not go ahead. On a PC whose policy makes an administrator's
  own account the owner of what they make, in place of Administrators, that goes only for the admin-only
  folder, and any other place is open to it for that moment. No test races this: it is reasoned from what each
  place lets a program do. What is unpacked is hashed again as it is copied into place, and the list of what to
  do comes from the package held open since it was checked, so changing what was unpacked gets nowhere. That
  folder and the install location cannot be renamed and replaced, and it will not write through a link at or
  below the install location. From the moment it opens its own file, and a data file if it has one, those
  cannot be changed or swapped.
- **What a package says it needs is not a protection.** An app that cannot run on this PC is refused before
  anything changes, by what the package records of its programs and drivers. That is there to save a person a
  failed install. A package can say what it likes, and the rules above are what stand between it and the PC.

### An installer in two files

A package too big for one executable is a data file, beside a small loader that is the stub and a footer.

- **A signature on the loader covers the data file.** The footer holds the data file's SHA-256 and length, and sits
  in what a signature covers. So changing the footer breaks the signature, and changing the data file leaves the
  signature valid, with a file that no longer matches what it vouches for, which is refused. The elevated tests
  check both ways with a throwaway certificate: one byte of the data file changed, a whole other package swapped in,
  and one byte of the footer changed.
- **A loader with no signature proves as much as any other unsigned installer,** which is nothing. Whoever can change
  the data file can change the footer too. The hash then only catches damage.
- **Nothing is read from a data file before it is checked.** It is looked for in one place, beside the loader, under
  the loader's name with `.wamdata`, and whatever has that name is what is opened, not what a link there leads to. It
  is held open with no write or delete sharing, hashed through that one handle, and only then parsed, through that
  handle. So once it has been checked, nothing can change it for as long as the installer runs. A file that is missing,
  a link, or of the wrong length or hash stops the installer, and it says what to do.
- **A bare stub still cannot come out signed.** What an install leaves to uninstall with is cut from the loader as
  from any installer, and is byte for byte the stub, with no signature.

## What a person chooses before a build

The app runs elevated and shows what it would package, and a person chooses. So that cannot be a way around any of this:

- **A choice only takes away.** There is a box for what a scan found, and none for what it left out. So what looks like a
  credential cannot be ticked, whatever it is in, and a license only comes with the License option. That also means a
  license in a folder left out still goes when that option is on, and the screen says so. A choice goes by what each thing
  is called, and one that names nothing does nothing.
- **Adding goes through the scan.** A near match is one more root for the same scan, so everything above and below holds for it.
  What is ticked is only ever an id, compared with what the scan would offer now, so it cannot name a folder of its own.
  [What is never offered](docs/discovery.md#near-matches): what is shared, another app's, under a link, in another account's
  folders, or holds any of those, however it is written: a short name such as `PROGRA~3` is refused, since these rules go
  by names. A hidden entry's folder is asked the same, one that calls itself another app or only its publisher is not offered,
  what goes by its name only comes from under its own publisher's folder or key, a key of another app's or a file another app's
  install record also lists does not come with it, and one in an account's own hive says nothing about a machine-wide app, since that hive
  takes no rights to write. What is left is a person ticking something
  that is close to the app and not its own, which an install record could not have said either. It says why it is offered.
- **What is left with nothing to run is not set up.** What a choice leaves out goes through the review an install goes by, and
  what that now refuses goes too. A service, task, or shortcut told by a path to use something left out goes with it,
  including where it is told to start, a shortcut whose icon only is there loses the icon, and
  a package says what was left out, for whoever installs it. A plain setting of the app's that names such a folder stays. What a
  program does by itself, such as loading a file it knows the name of, cannot be told.
- **A build goes by the scan on the screen, and only that.** One of another app, or of what the window no longer says, is not
  used. A package holds what is read when it is built, with the same checks before and after each file. A file or license file
  that has come to hold a private key since the scan stays out, and the installer lists it with the rest. A `.key` or `.pem` that
  cannot be read to tell, because it is denied or too big to read, counts as one, since a package is read with more rights than
  that look has.

## A drive from another PC

The app runs elevated and reads a drive it has no reason to trust, which may be from a machine someone else
controlled. So:

- **What a drive says is only ever a path on that drive.** One thing maps a recorded path to where it is now.
  Only a full path on the source's Windows drive has an answer, in ordinary names. A rooted or relative path
  would depend on where this process is, `..` could climb out of a volume mounted on a folder, and a share would
  hand its server this account's password hash. All of those are left unread, and the build lists them.
- **No link on the drive is followed.** A junction or symbolic link on another PC's disk is resolved against this
  PC when opened, whatever it looked like there, and looking through one to a share is enough to connect to it. Each
  path is checked from the drive's root down when it is found and again just before it is read, and that check comes
  before anything else looks at it. The Windows folder, the hives, and the profiles are checked too.
- **What a folder's listing says is not what opening it does.** Windows drops a dot or a space from the end of a name,
  so a real folder `x.` opens the link `x` beside it, and a link `x ` reads as the real `x`. So each thing found by
  listing a folder is asked about by name before it is opened, and a walk goes in only after that. A name that ends
  that way, a name that is not text, or one this Windows would open as a device, is not read. A path a value records is
  first read as Windows would read it, so that it is the real name that is asked about.
- **There are limits on what a drive can make this do.** A hive is copied by reading it, or in backup mode if that is denied, where
  how much room it takes is watched, since that brings streams a size says nothing of, though that route has not been run on a really
  denied hive. Either way that is up to 4 GiB, and 32 GiB for all of a run's, by what was copied, not what a size said. There are limits on a program, an install log, an AppX manifest, a task, how many tasks an app keeps,
  how many accounts are listed, and how much of the registry is captured. How much of an app's own files can be read
  into a package is checked against the room there is, by what the listing says of each, and a file can only hold as
  much as was read.
- **A disk image is attached read-only, with no drive letter,** so nothing writes to it and nothing else on the PC is
  offered it. Its volumes are mounted on folders inside an administrators-only folder under
  `%ProgramData%\WinAppMigrator\images`, read as a drive is, and detached afterward. One Windows already has attached is
  refused, since whatever attached it may be writing to it, and so is a differencing disk, before it is attached, since it
  names another disk Windows would open too, wherever it is, a share included. A run that dies leaves an image attached until
  the app next starts or Windows restarts, and the sweep only detaches one whose volume is still mounted in that run's
  folder. The record of it is kept until it is no longer attached.
- **The drive is not written to.** Loading a registry hive can replay its logs into it, so hives are copied to an
  administrators-only folder under `%ProgramData%\WinAppMigrator\hives`, and the copies are loaded. They can hold
  secrets, and are removed afterward. A run that dies leaves them, and hives loaded, so the app sweeps those when
  it starts. It goes by a lease each run holds, so it leaves another run's alone, and it only touches a key named
  the way this app names one.
- **A loaded hive is protected by its own permissions, not the folder's.** While a scan or a listing runs, the key a hive is loaded
  at is readable by whoever its security descriptor allows, typically any user for `SOFTWARE`. And a program holding that
  key open keeps it from being unloaded, so after about five seconds this gives up, and the hive and its copies stay until the next
  sweep. Nothing can write to the drive by this. This has not been narrowed, since it takes a running program of someone on this PC,
  which can read what the account running this could already.
- **Registry links depend on Windows.** A key in a hive can be a link to somewhere else in the registry, and this does
  not open them specially. On the runner, Windows refused `reg query` through one out of a hive loaded from `SOFTWARE` and
  from `NTUSER.DAT`, and what a link in those and in `SYSTEM` led to did not reach a package, which is tested. If Windows
  ever allowed that, nothing here would stop it.
- **Loading a hive runs Windows' own parser on it.** A drive made to attack that parser needs no bug here, and this
  project cannot do anything about one. Read a drive from someone you do not trust on a machine you can lose.

## Another PC over the network

**Network PC…** reads a PC through WinAppMigrator Client, which runs there elevated. What it reads is treated as a drive's
is, above, and the link adds this:

- **Only a PC with the code reads anything.** The six digits are used in SPAKE2, which does not send them and gives someone
  listening nothing to guess them from. Someone else on the network gets one guess per connection, 2 seconds apart, and the
  client makes a new code after five wrong ones, which it shows. After 20 wrong codes it lets nothing pair until it is started
  again, so a guess gets in one time in fifty thousand at most. The code is random each run, unless a script gives one with
  `--code`.
- **What crosses the network is encrypted and checked.** ChaCha20-Poly1305, one key each way from HKDF over the pairing,
  and a count as each nonce: a message changed, replayed, reordered or reflected is refused, and the link ends.
- **The client only reads, and only below the snapshot's root.** Every path is checked for names Windows would read as
  something else and for `..`, and each folder on the way for a link, which is never followed. It writes nothing on the PC
  but its own record, a snapshot, two firewall rules, and while it runs a copy of itself in Program Files, all removed when it
  stops or by its next run.
- **The client keeps passwords and keys back, whoever asks.** The source is public, so anyone can change the app to ask for
  more than a build needs, and a person can be talked into reading a code out. So the client itself refuses, with a code or
  without (`winappmigrator_link::secrets`):
  - where Windows keeps secrets: the `SAM` and `SECURITY` hives and a domain's `ntds.dit`; the `Protect`, `Credentials`,
    `Vault`, `Crypto`, `Ngc`, `Wlansvc` and `Group Policy` folders in Windows' own `Microsoft` folders; `System Volume
    Information`; the page, swap and hibernation files; crash dumps in the Windows folder; and an unattended setup's answers;
  - what is in a file named as a store of passwords or keys, such as a browser's `Login Data`, `logins.json`, `id_rsa`, `.env`,
    `*.kdbx` or `*.pfx`. The app goes by the same names for what it leaves out of an installer, so a build loses nothing. It can
    still see that the file is there, to say it was left out.

  This goes by names, short ones like `LOGIND~1` too. It cannot know what is in an app's own files, which a paired PC can read,
  so give the code to nobody you would not let sit at that PC. Clients before `0.7.8` refused only `SAM` and `SECURITY`.
- **Run the client from a USB drive or a folder only you can write to.** Once Windows has asked whether it may run, it copies
  itself into Program Files and runs that copy. Someone else who could write to the folder it was run from could, in that
  moment, put a program of their own in its place, and have that copied and run instead.
- **The client is reachable from the local network while it runs.** Its rules allow its two ports from the local subnet,
  for whoever is there, and only the code stands between them and the PC's files. Run it on a network you know, and stop it
  when the build is done. Discovery is in the open: anyone there can see the PC's name and Windows.
- **What it says about itself is not trusted.** A PC's name and Windows, from discovery or from the client, are shown and
  nothing more. What the build reads from it is a drive's to this app, so everything above about a drive applies.
- **What it answers is held to what it said first.** What the client first says of a path is kept until it is disconnected,
  and a file is never read past that size, nor is more than was asked for taken. A folder's listing ends at 250,000 entries,
  and a name in one that would lead out of the folder, such as `..`, `C:\Windows` or `\\server\share`, is dropped. A request
  has two minutes in all, however slowly its answer comes, and Disconnect ends one that is waiting.
- **Saving the client writes through no link.** A folder that is a link is refused, and the client and its note are written
  under a new random name and renamed, with a link of their name taken away first, not what it leads to.
- **The client is signed**, by the release workflow, as the app is, and the UAC prompt names Randy Northrup as its
  publisher. A Windows 7 without the root it chains to, Microsoft Identity Verification Root Certificate Authority 2020,
  cannot check it and says the publisher is unknown, which leaves checking its file the only way to know it is the one the
  app saved. The Windows 7 SP1 VMs, with no internet and none of its later updates, lacked that root; with it added, the
  64-bit one found the signature valid. Either way, save it from the app, on a drive or folder only you can write to.
- **A DLL beside the client is not loaded into it.** It imports only DLLs Windows always loads from System32, and runs
  from a copy of itself in `%ProgramFiles%\WinAppMigrator Client`, which only an administrator can change, since Windows
  looks beside a program first for some DLLs it loads later. Its tools get an environment of Windows' own. See
  [why the client may be signed](docs/signing.md#why-the-client-may-be-signed).

## Another account's data

An installer holds one account's data. A scan loads only the hive of that account, and leaves out what is in
another's folder, however a value came to name it. A folder name is what is compared, by where it really is, so a short
name, or a link that points at another account's folder, is left out too.

An account can write some of what says where an app is with no rights at all: an uninstall entry and an App Paths key in
its own registry, and its own shortcuts. So what these say does not count for much:

- Only the install location in an app's machine-wide record may be in another account's folder, and only as it is
  written, with no link on the way. Any account may be able to make a folder on `C:\`.
- An app installed for one account has to be in that account's profile or be owned by that account, its folder as well as
  its program. That covers a redirected folder outside a profile, which no profile check would see, and on a drive, what is
  left of an account in `Windows.old` or the recycle bin. It goes by the folder's owner, which a drive keeps, so an app that
  account's installer put somewhere as an administrator, or on a volume with no permissions, is refused too, and says so.
- A machine-wide app does not go by an account's shortcut or App Paths key to find its program, since either could name
  any folder, which would be taken whole.
- What is found by an app's name in an account's `AppData`, Documents, or Saved Games has the same rule: it has to be in
  that account's profile or owned by it. A link there, or a value for where Documents are, could otherwise reach anything
  an administrator can read.
- An app installed for one account gets nothing machine-wide by its name, in files or the registry, since its name is whatever its entry says
  and `ProgramData\<name>` may be anyone's. Its install log can only name that account's registry and files in its own
  folders.
- A machine-wide app's install log is only believed if only administrators can change it. It names files and registry
  values to package, it sits in the app's own folder, and editing a file keeps its owner, so its permissions are read too.
- A folder in `ProgramData` or Public Documents that is a link is not followed, because anyone can make one there. A
  license store there is treated the same way.
- A scheduled task that runs as anyone but the account being read or one of Windows' own is left out, with a warning.
  Task principals are usually SIDs. A name that cannot be told from a person's counts as one. One that says it runs as
  Windows, on this PC, has to be a file only administrators can change, since tasks are read from files and any account
  can make a file in that folder, which the Task Scheduler would never run but a package would register. One that ran as
  the account being read goes with no one named in it, and runs as whoever installs it, as a group of theirs does.

**On this PC, a share is not looked at** either, since a value in any account's registry could name one, and looking
would connect as the administrator running this, including when the app starts. Anything that is written as not on a disk
of this PC, such as `\\localhost\C$`, `\\?\GLOBALROOT`, or `\??\UNC`, is left out, and the build lists it. So a Documents
folder redirected to a share is not included, and an app on a share cannot be built from. A drive letter mapped to a share
counts as a disk, if the elevated session has one. Names Windows would read as another, as on a drive, are refused here too,
since any account can make a real folder `x.` beside a link `x`.

**What is left is a race.** A build asks again before and after reading each file whether it leads into another account's
folder, or goes through a link that was not there when it was scanned, and a file that fails that is taken back out of the
package. Whoever can write in a scanned folder could make
part of it a link and undo that around the moment a file is opened, and they would have to know a name that is there.
Closing that needs the opened file's own path from Windows, which takes `unsafe` code this project does not otherwise
have in the core. A link that was there when scanned is asked about too, in case it leads elsewhere by then. A stale
machine-wide record that names a folder any account can make, on `C:\`, can lead to wherever a link there does, as long
as that is not in another account's profile. A symbolic link to a share, which needs Developer Mode or that right, is also
still followed on this PC, by anything looking at a folder an account's value or listing names. A hard link in a scanned
folder looks like any other file, though making one takes being able to open the file. Folder and task names of other
accounts can appear in a package's warnings. The folder picker is Windows' own and runs before any of this, so what the
shell itself does on browsing a hostile drive is not something this controls. An installer is written where whoever runs
the app says, by default in that account's folders, not those of whoever is signed in, whose data it may hold.

An elevated process can be run by another administrator than the person at the PC, whose `%APPDATA%` and
`HKEY_CURRENT_USER` are not that person's. So who a scan or an install is for comes from the owner of this session's
real `explorer.exe`, and what is written goes to their folders and hive. With more than one owner, or none and a
system account running this, it could not be told, and per-user data and settings are left out and it says so. With
no desktop in the session at all, as under a scheduled task, it is the account running this.

The folders are the ones the registry records for that account, which it can change with no rights at all, and an
elevated process writes wherever they point. So each has to be inside the profile, which only administrators can
change. Documents and Saved Games also cannot be under `AppData`, where a file can run by itself. What cannot go to
one goes under the install location, and the installer says so before it starts.

## Undoing an install

A rollback and an uninstall both run elevated, and do what a record says, on locations other programs
may be able to write to.

- **The record is in one fixed place.** Each install has a folder at
  `%ProgramData%\WinAppMigrator\installs\<id>`, and nothing reads a record from anywhere else, or takes
  a path to one. Anyone can make a folder in `ProgramData`, so each level is checked to be a real folder
  that administrators own and only they can change, and one that is not is never used. If it cannot be
  made safe, the install does not start, since it could not be undone. An id must be what this code
  would have named a folder before it goes near a path. Nothing a package installs can go there.
- **It can hold secrets.** The record keeps registry values and environment variables as they were, so
  it is closed to everyone else. None of that goes in a log, which holds paths and key names only, and
  which only administrators can read. A file it replaced is moved aside with the permissions it had, so
  whoever could read it before still can, by a path they would have to know.
- **Links.** An install location that is a link or under one is refused, and so is a data folder it would
  write to, because whoever can write beside a link can change where it leads at any moment, with no need
  to empty anything. Use the place it leads to instead. A volume mounted on a folder is allowed if Windows
  gives that folder as where it is, though if others can write beside that folder, they can change that too.
  If Windows gives a drive letter instead, it is refused, so use that. Neither has been run on a real
  mounted volume. For each
  delete and restore, and each file an install writes, it holds every folder on the way and keeps a hidden
  file open in the last one until it is done. A held folder cannot be moved, and a folder with something held
  in it cannot be emptied, which it would have to be to become a link. The folder it is all under is held
  for the whole install, so what is above it cannot change, and it is checked to be real again for each file.
  So making what it does wait, which whoever can write to a file can do to a rename, does not let anyone lead
  it somewhere else. An uninstall also checks that the folder still leads where it did during the install.
  Whatever fails any of that is left alone and reported, even if what is at the other end is byte for byte
  what it would have removed. Each subfolder below the root and each hidden pin file is opened relative to
  its held parent directory handle (`NtCreateFile` with `RootDirectory`), and the pin is verified to have
  a single link and a kernel final path (`GetFinalPathNameByHandleW`) directly inside the held folder; see
  [known gaps](#known-gaps) for what remains.
- **Only what it did.** An uninstall, and undoing an install that never finished, delete a file only if it is
  still what the install wrote, and put back a value only if it still holds what the install wrote. They
  remove only the entries added to `Path`, a key or folder only if it is empty, and a service or task only if
  it still runs what was installed. A file an install replaced comes back, or beside what has changed since, and if that
  cannot be done the record stays, with the file in it. The package's own say-so about how to remove it, such as
  `UninstallString`, is dropped when installing. Only one install or uninstall runs at a time.
- **The uninstaller is never in the install folder,** where non-admins may be able to replace it. Settings
  runs it elevated, so it is in the admin-only folder, where anyone can start it and find out it needs
  elevation, and only administrators can change it. It is never signed, even when the installer was:
  [why](docs/signing.md#the-uninstaller).
- **It removes itself without running anything from a place others can write to.** A running program cannot
  delete its own file, so after it exits, `cmd.exe` from the Windows folder removes the folder. It runs
  from its own folder, with the whole command on its command line and `ping` by its full path, and with
  `/D`, so that the `AutoRun` command in the signed-in user's registry does not run with it. If it cannot, what
  is left is that file, in that folder, and the next install removes it.

## An installer can contain secrets

Treat an installer as being as sensitive as the PC it came from.

**What is left out.** A registry value, a service's setting, an environment variable, or a command-line
option named for a credential (`Password`, `ApiKey`, `Token`, `ClientSecret`, and so on), or holding a connection
string or URL with one in it, or a blob only DPAPI can read, is not captured at all, whatever else was asked
for. Nor are files named for what they hold (`.env`, `id_rsa`, `credentials.json`, `passwords.txt`, a browser's `Login Data`
and what SQLite keeps beside it, `*.pfx`, `*.kdbx`, `*.ovpn`, and so on), a `.pem` or `.key` that holds a private key or cannot be
read to tell, a `.key` that is a key in binary, or a `.crt` or `.cer` that holds a private key. They are named when you build and in the
installer, and never with what they hold. Since there is nothing of them in a package, there is nothing to
overwrite what the other PC has, and you may have to enter them again.

With the License option off, the same goes for license files, values, variables, and options, by the same rules
that find them when it is on. With it on, license files and stores come along, and so do license values in an account's key. A
license value in machine-wide settings or under the publisher's own key, and a store tied to the hardware, are only named.
Credentials still do not come along.

**With the User Data option off, what an account keeps for an app in its part of the registry stays behind too:** recent
files and folders, saved sessions, the hosts it has been to. All of it goes but what Windows itself looks in for an app, such as
file types, COM classes, App Paths, Run values, its entry in Settings, and what that entry in Default apps points at, and a
plainly named value in the app's own key whose whole data is a path in the app's own folder. That value has to be no more than two
below `Software`, or three if it is called what an installer calls where it installed. This goes by where a value is, so nothing
that finds one can get round it. It says how many went from which app's key and nothing below that, since a host can be what a key
is called.

So does what a scan finds of an app's data with the option off, which only the screen is told of: a package says nothing of
those files, what they are called, or a credential among them, and a folder of an account's that you left out is named without
its path. What says a folder is an account's is that it is under one called `Users`, or that the account's own settings say it
keeps something there, as a Desktop or Documents moved to another drive. The account's settings are only there for an account being
scanned or building, so another account's folders somewhere else can still be named in a warning or in what you left out.

An account's environment variables only go if all they say is where the app is. A service that ran as someone is said to have run
as an account of its PC, and is set up as `LocalService` as before. One told to work on a place in an account's folders goes only
with the option on, and a setting of one that names such a place stays behind. A scheduled task goes without who it was for or what
anyone wrote about it, and a task or shortcut that has been given a path, an address, or a person that is not the app's goes only with
the option on. Plain words stay: they are how an app is told what to do, though one person's word could be `bank-prod`. A shortcut in an
account's folders goes only if it just opens the app, or for an app installed for that one account, if all it says is about the app.

With the option off, a build looks through all it wrote about the app for those last, and says on the done screen, before its other
warnings, where it found any. It goes
by the names and folders it knows of and, by what they look like, anyone's folder under `Users` and anyone's id, in UTF-8, UTF-16 either
way round from any byte, and Windows-1252, ignoring case, and in what is written as hex or a list of numbers, with a known id in binary
too. A name only counts where it is used as one, so an account called `Will` is not found in every sentence. It does not see anything
encoded another way, such as Base64, a name by itself in a place nothing says it is one, or a large file of two bytes a character
with no zero in any of it. A file it could not read is said, as it may say anything. It does not change what it finds, and it
does not look in the app's own files, or in license files. What stays can still say something: an ODBC source can name a server and a user, and a plainly
named value in an app's own key that points in its folder could be called anything. With the License option on as well, a license
value in an account's key goes where it was, so its key's name goes with it, and so does the path of a license file in an account's
folders.

**What this cannot catch.** This goes by names and a few shapes of text, and a heuristic cannot find every secret:

- It does not look inside an app's own files. A password in a settings file, a database, or a format of its own is
  copied like the rest of the file, and that goes for everything the User Data option adds.
- A value whose name does not say what it holds, such as `Data` or `Blob1`, is captured, unless what it holds has one
  of those shapes.
- Rules that catch more would break more apps, so `TokenizerPath` and `PasswordPolicyVersion` are kept, and a file
  called `tokens.txt` is too. A `.key` in binary is known by its shape alone, so one of a kind of its own is not, and a `.crt`
  is only read up to 1 MiB, so a private key in one bigger than that is not found.
- With the User Data option on, an installer says which PC it came from. With it off or on, what it holds can say more. Some of
  what a setup keeps of who ran it stays behind: an Inno Setup app's uninstall log, `unins000.dat`, which names the PC and the
  account and can hold paths in that account's folders, the account, name, and organization in its entry in Settings, and where a
  Windows Installer setup was run from. A serial typed into a setup is a license like any other, so it stays behind with the License option off, and
  with it on, one for a machine-wide app is only reported. An app installed for one account has that account's folders in
  the paths a package records. A shortcut in an account's own folders with the option off is said with no account in it.
- What is encrypted some other way than DPAPI is copied as it is, and is not decrypted to look.

So an installer can contain secrets, and **it has to be handled accordingly**: do not post one or send it to anyone you
would not hand the PC to. Reading the list of what was left out tells you what was found, and says nothing of what
was not.

With the User Data option on, the package also records the name of the computer the app was on, and the name of that
account's profile folder, and the installer shows them. With it off, it records neither. That is what the package says of
where it came from. An app can keep that computer's name in its own files or machine-wide registry values, which go in
as the app has them, and nothing looks for it there.

## How the executables protect themselves

Both executables run elevated and the app is signed, which makes them targets for loading someone
else's code under their name. [docs/signing.md](docs/signing.md) covers the protections, and why
the installer stub must never be signed.

An elevated program takes its environment from what its account has set, by how Windows builds it, and that takes no rights to
change. So what draws a window takes nothing from there, the tools these start get a fixed environment, and Windows' own folders
are read from the registry. CI sets those variables on the process itself to show that, and has not gone through a real
`HKEY_CURRENT_USER\Environment` and a real UAC prompt. An account's own folders can still be read from there, such as where the
chosen light or dark mode is kept, which holds one of two words.

## Known gaps

These are the ones that matter most for deciding whether to run an installer. [docs/PLAN.md](docs/PLAN.md#open-issues-most-important-first)
tracks what is planned for them.

- An install location outside a protected folder, such as `D:\Apps`, stays writable by other
  programs on the PC, which can change the installed files afterward. Choose a location under
  `C:\Program Files` for anything that installs a service or a driver. While an app is being installed or
  undone, [each folder is walked and pinned relative to its held parent handle](#undoing-an-install), and
  every hidden `.wam-pin-` file is checked to have a single link (`GetFileInformationByHandle`) and a kernel
  final path (`GetFinalPathNameByHandleW`) directly inside that held folder while neither handle permits
  rename or deletion. If a process with write access converts an empty held folder into a junction at the
  exact instant the pin is created, NTFS may briefly create and immediately delete-on-close the empty hidden
  file in the junction target before the kernel-path check detects and refuses it; no install file is
  written there, and the install stops. A power cut mid-operation leaves an empty hidden `.wam-pin-` file,
  which does nothing, and goes if the folder it is in does.
- A file or folder in an install that someone else can write to can be kept open to make an undo fail. It
  is reported and can be tried again, and an install that never finished stops the next install until it
  can be undone. If that cannot ever happen, an administrator removes its folder under
  `%ProgramData%\WinAppMigrator\installs`.
- The installer now locks its own live executable image once at startup (`open_running_executable()` using
  `QueryFullProcessImageNameW`, `FILE_SHARE_READ`, `FILE_FLAG_OPEN_REPARSE_POINT`, and kernel file-object
  identity verification via `NtAreMappedFilesTheSame` against `GetModuleHandleW(NULL)`, returning the
  normalized DOS path from `GetFinalPathNameByHandleW`) and verifies its package and signature against that
  same locked file, closing post-UAC executable and parent-directory rename-and-decoy swaps (including
  across 8.3 short paths and junctions). Still, read the signature line in the window for unsigned
  installers. On a source PC, **WinAppMigrator Client** still resolves its own path via `current_exe()`
  before copying itself into `%ProgramFiles%\WinAppMigrator Client`, leaving a brief window between UAC
  approval and that copy if run from a folder an untrusted process already controls.
- A package that may run its own files can also run them as a Microsoft-signed runtime installer's
  neighbor, since that installer loads DLLs from its folder. This adds nothing to what such a package
  can already do with its own files.
- The app writes small per-user preferences (theme, language, and last output folder) under `%LOCALAPPDATA%`
  via a randomized temporary file opened with `create_new`, `share_mode(0)`, and
  `FILE_FLAG_OPEN_REPARSE_POINT`, renamed into place, and skips writing if any ancestor is a link. A program
  running as that account could still turn the `%LOCALAPPDATA%\WinAppMigrator` folder itself into a link
  between the ancestor check and the write.

## Licensing data

WinAppMigrator helps an owner move their own license. It reports whether a license is likely tied
to the machine, and restores what can be restored. It never decrypts license data, bypasses or
emulates activation, or emulates a hardware dongle. You are responsible for following the license
terms of the software you migrate.
