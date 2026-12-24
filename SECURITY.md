# Security policy

## Supported versions

Security fixes are provided for the latest release on the `main` branch.

## Reporting a vulnerability

Please report suspected vulnerabilities privately to the maintainer
(Mhyar-nsi) through GitHub's private vulnerability reporting on
`https://github.com/Mhyar-nsi/lithium/security/advisories/new` or by direct
contact if that is unavailable. Do not open a public issue, discussion or pull
request for a vulnerability.

Include:

- the affected version or commit;
- a description of the issue and the trust boundary affected;
- reproduction steps or a proof of concept, if possible;
- any suggested mitigation.

You can expect an acknowledgement within a few days. Please allow time for a fix
and coordinated disclosure before publishing details.

## Scope

In scope includes authentication/session/CSRF bypasses, privilege escalation
from `lithiumd` to root through `lithium-privd`, path traversal or symlink
attacks in privileged writes, secret disclosure, webhook signature bypass,
command injection in build or runtime handling, and container escape
primitives caused by Lithium's configuration.

Out of scope: issues that require an already-compromised root account, denial
of service by an authenticated administrator, and vulnerabilities in upstream
components (Git, Caddy, Podman, Docker, Railpack, kernel) unless Lithium's usage
makes them exploitable across a trust boundary.

See [docs/architecture/security.md](docs/architecture/security.md) for the
security model.
