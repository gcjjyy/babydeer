# Security

Archives come from strangers, so an archiver has to expect malicious ones. A
report of a weakness is very welcome.

## Reporting

Please use [private vulnerability reporting](https://github.com/gcjjyy/babydeer/security/advisories/new)
instead of a public issue. Attach the archive that shows the problem, or describe
how to build it, and name the version (`babydeer --version`) and the operating
system.

Fixes are made for the latest release.

## What Baby Deer promises

* Extracting an archive creates and changes files only below the destination,
  whatever the archive says, also through links and when several entries work
  together.
* What the list shows is what gets extracted.
* Files from an archive that was downloaded stay marked as downloaded (Windows
  and macOS).
* Memory and time are bounded by the size of the input and by known limits, not
  by numbers written in the archive.
* Existing files are only replaced if you said so, and only by complete files.
* Passwords do not end up in logs, settings or process lists, unless you pass
  them as a command-line argument.
* Update checks are off by default. Only the desktop updater contacts GitHub on
  request or when enabled. It sends no archives or file names. It verifies the pinned
  public key and signed version before installing. Manual installation asks for
  native confirmation. Automatic installation requires a separate opt-in with
  native confirmation in the app, or explicit configuration on the command line.
  An imported settings file cannot grant this permission. The start screen offers
  ten seconds to cancel, and the app checks again for unfinished work before restarting.

Anything that breaks one of these promises is a security problem. So is a crash
caused by an archive, even if nothing worse seems possible.

## How it is built

The readers are written in Rust without `unsafe` code and cannot touch the file
system: they only turn bytes into bytes. One module, `extract` in `babydeer-core`,
decides what is written where. The exceptions are the reference implementation of
Zstandard, which is written in C, and the calls to Windows and macOS for file
types and menus.

Every format is tested with systematically damaged archives. Release files are
built by a public workflow, and `gh attestation verify <file> --repo gcjjyy/babydeer`
proves that a download comes from it.
