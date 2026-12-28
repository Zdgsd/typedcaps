# Security Policy

## Supported versions

| Version | Supported |
|---------|-----------|
| 0.1.x   | Yes       |

## Reporting a vulnerability

Please report vulnerabilities privately via GitHub Security Advisories
("Report a vulnerability" under the Security tab of this repository),
not via public issues. We aim to acknowledge within 7 days.

## Scope note

typedcaps structures authority in first-party code; it is not a
sandbox for untrusted code. The lexical checker (`typedcaps-check`)
cannot see macro-expanded paths, trait dispatch, or FFI. Bypasses of
that documented scope are limitations, not vulnerabilities — but
reports that sharpen the documentation are welcome as regular issues.
