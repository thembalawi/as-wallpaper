# Security Policy

## Supported versions

The latest release on crates.io.

## Reporting a vulnerability

Report vulnerabilities privately through GitHub:
[Report a vulnerability](https://github.com/thembalawi/as-wallpaper/security/advisories/new).

Please do not open a public issue for a security report. You get a response within a week.

## What counts

- Keys captured while no wallpaper is engaged, or sent anywhere but the attached window.
- Input or restyling reaching a window the host did not pass, for example through a reused window handle.
- A way for another process to make the crate attach to, restyle or forward input to a window.
