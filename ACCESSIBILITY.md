# Accessibility

WinAppMigrator should be usable by everyone who has an app to move, whether you use a keyboard alone, a screen reader, a
magnifier, a contrast theme, larger text, or anything else. If something here stops you, that is a bug in WinAppMigrator, and
we want to hear about it.

This page covers the app, the installers and uninstallers it builds, WinAppMigrator Client, and the website,
[winappmigrator.com](https://winappmigrator.com/). It says what we aim for, where it works, what does not work yet, and how to
report a barrier.

## What We Aim For

The aim is [WCAG 2.2](https://www.w3.org/TR/WCAG22/) level AA, for the programs and for the website. It is an aim, not a
certificate: we assess it ourselves, and no outside body has checked it. The
[Accessibility Conformance Report](docs/ACCESSIBILITY.md) goes through it criterion by criterion, and says where we fall short.

- **Keyboard.** Every control can be reached with Tab and Shift+Tab, in reading order, and used with Enter or Space. The one
  with the focus has a visible outline, and nothing traps the focus.
- **Screen readers.** Every control has a name, a role, and its state. Progress is announced as it changes, and a problem at once.
- **Contrast.** Text is at least 4.5:1 against what is behind it, in light and dark. Windows' contrast themes are followed.
- **Larger text.** Windows' Text size setting is followed, up to 225%.
- **Motion.** With Windows' Animation effects off, nothing moves by itself. Nothing flashes, and nothing makes a sound.
- **Language.** The programs speak 24 languages, laid out right to left where the language is, and tell a screen reader which
  one they are in.

## Where It Works

| Part | Runs on | Notes |
| --- | --- | --- |
| The app, installers, and uninstallers | 64-bit Windows 10 and 11 | They use Windows' own accessibility interface, UI Automation, which Narrator, NVDA, and JAWS read. |
| WinAppMigrator Client | Windows 7 and later | A console window with plain text. It asks for nothing but to be closed. |
| The website | Any current browser, though we check it only in Chromium | Every page has a link that skips to its content, and works with a keyboard. |

**What has been checked:** automated checks run on every screen and on every page of the website whenever they change:

- the name, role, state, size, and keyboard reach of every control, in English, in Arabic, and in two test languages;
- [Axe.Windows](https://github.com/microsoft/axe-windows), Microsoft's rules for UI Automation, on the real windows, on
  Windows 11 on Arm and Windows Server 2022 and 2025;
- [axe-core](https://github.com/dequelabs/axe-core) on every page of the website, in Chromium, in light and dark.

**What has not been checked:** nobody who relies on a screen reader, magnification, or a contrast theme day to day has tried
it yet, and we have not recorded a session with Narrator, NVDA, or JAWS. Automated checks find some barriers, not all. If you
use one of these, your report is worth more than any of our checks.

## Known Limitations

| What you may run into | What you can do |
| --- | --- |
| **The list of apps is not a table to a screen reader.** Each row is read as one name, with the app, its publisher, and its version. You cannot move through it by column. | Press Ctrl+F and type part of the app's name to shorten the list. |
| **Pairing with another PC needs a six-digit code,** read from that PC's screen and typed. It cannot be copied across. There is no time limit on typing it. | Read the old PC from its drive or a disk image instead, which needs no code. |
| **In Arabic, Persian, Urdu, and Hebrew, WinAppMigrator Client speaks English,** because a Windows 7 console cannot show those languages in order. It says so when it does. | The app on the new PC is fully in your language. |
| **A tooltip can close when you move the pointer onto it,** which can be hard with a magnifier. | Move the keyboard's focus to the control instead, which keeps the tooltip open. A tooltip only repeats what the control's name or the screen says. |
| **At the largest text size on a small screen, some lines may need scrolling sideways.** We have checked that each window's main action can be reached, and not every line on every screen. | Make the window larger, or lower Text size a little. |
| **The windows always use Segoe UI,** and Windows' own fonts for other scripts, not a font you choose. | None yet. |
| **All languages but English were translated by machine,** so a screen reader may read out odd wording. Most of the website's guide is only in English. | [Report a translation problem](https://github.com/RandyNorthrup/WinAppMigrator/issues/new?template=translation-problem.yml). |

## Reporting a Barrier

[Open an accessibility report](https://github.com/RandyNorthrup/WinAppMigrator/issues/new?template=accessibility-problem.yml).
The form asks what you were trying to do and what stopped you. Everything else on it is optional, but these help:

- where it happened: the app, an installer, an uninstaller, the client, or the website;
- how you use your PC, such as your screen reader and its version, or keyboard only;
- your version of Windows, and of WinAppMigrator.

You do not need to say anything about a disability, or to send a picture. Reports are public and need a free GitHub account, so
leave out anything private, and never attach an installer.

**What happens next.** WinAppMigrator is kept by one person, so we cannot promise a date. We do promise this:

- we take your word for what you ran into, and do not ask you to prove it;
- a barrier that stops someone from finishing a move, an install, or an uninstall goes ahead of new features;
- if there is a way around it, we tell you while a fix is made, and add it to the list above if it will take a while;
- we say so on your report when it is fixed, and ask whether it works for you.

## If You Contribute

A change to a screen or to the website keeps these true:

- Everything can be reached and used with the keyboard, and the focus can be seen.
- Every control has a name, in all 24 languages. Color or an icon is never the only thing that says something.
- `cargo test --workspace --all-features` passes. Its accessibility checks go through every screen, so a new screen or state
  needs adding to them. See [docs/gui.md](docs/gui.md).
- A page of the website passes `.github/axe/scan-site.mjs`, which CI runs before the site is published.
- Pictures have a text alternative, links say where they go, and headings do not skip a level.

If you change something listed here, change this page and the [conformance report](docs/ACCESSIBILITY.md) with it.

## Who Looks After This

The maintainer, [Randy Northrup](https://github.com/RandyNorthrup), who reads every report. This page and the conformance report
are looked over for each release. To suggest a change to either, open an
[issue](https://github.com/RandyNorthrup/WinAppMigrator/issues) or a pull request.
