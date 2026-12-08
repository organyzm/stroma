# Security policy

## Reporting a vulnerability

Please report vulnerabilities **privately**, never in a public issue or pull request:

- by e-mail to **julien.vinckel@ik.me**, with "Stroma security" in the subject;
- or with GitHub's private vulnerability reporting on this repository, when it is enabled.

Say what you found, how to reproduce it, the version (`/_stroma/v1/version`, or the commit) and what an attacker gains.
You will get an answer within a week. Please give us a reasonable time to fix it before you disclose it; we credit
reporters who wish it.

## Supported versions

Stroma is in early development: only the latest release (0.1.x today) and `main` receive security fixes.

## Scope

What Stroma guarantees, against whom, and what it does not (the homeserver, the Stroma host, capabilities, agents):
[docs/security.md](docs/security.md). A report that one of those guarantees does not hold is in scope; a limit that
page already states is not, unless you found a way to make it worse. Stroma has had no independent security review.
