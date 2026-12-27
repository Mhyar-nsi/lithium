# Access from a Windows host

This page records how to reach applications on a Linux Lithium host from a
Windows machine, and the results verified during acceptance testing. The test
host was a Linux VM at `192.168.21.131`; the client was the Windows host that
started the checks.

## Verified results

The checks were run from Windows with PowerShell `Test-NetConnection` and
`Invoke-WebRequest` against the VM IP address.

| Application | VM URL | TCP reachable | HTTP check from Windows |
| ----------- | ------ | ------------- | ----------------------- |
| Node Compose API + worker + PostgreSQL + Redis | `http://192.168.21.131:4100/readyz` | Yes | 200; PostgreSQL 16.16 and Redis TTL roundtrip ready |
| Go native API + PostgreSQL | `http://192.168.21.131:4101/readyz` | Yes | 200; record created and listed |
| Python native API + MongoDB | `http://192.168.21.131:4102/readyz` | Yes | 200; item created and listed |
| Multi-service Compose matrix | `http://192.168.21.131:4200/readyz` | Yes | 200; MariaDB, MongoDB, Redis, RabbitMQ, NATS and MinIO checks all true |
| Go Dockerfile container | `127.0.0.1:4103` on the VM only | Not applicable | Loopback-only by design; not reachable from Windows directly |
| Lithium dashboard | `127.0.0.1:8080` on the VM only | No | Loopback-only by design; use an SSH tunnel |
| Static acceptance site | Caddy route on the VM | Not exposed | Served through Caddy with a test domain on the VM (`Host: static.lithium.test`, HTTP 200); the original disabled Caddy configuration was restored |

Functional checks from Windows also passed:

- `POST http://192.168.21.131:4100/records` returned `201` and the record was
  stored in PostgreSQL.
- `POST http://192.168.21.131:4100/jobs` returned `202`; polling the job
  returned `state: completed` and `result: processed:WINDOWS JOB`, which shows
  that the BullMQ worker consumed the job through Redis.
- `POST http://192.168.21.131:4101/records` returned `201`.
- `POST http://192.168.21.131:4102/items` returned `201`.
- `GET http://192.168.21.131:4200/matrix/check` returned `200` with every
  service check `ok: true`.

These are HTTP and TCP checks run from PowerShell. They are not a visual
inspection of the dashboard or pages in a Windows browser.

## PowerShell commands

```powershell
# TCP reachability
Test-NetConnection -ComputerName 192.168.21.131 -Port 4100 -InformationLevel Quiet
Test-NetConnection -ComputerName 192.168.21.131 -Port 4101 -InformationLevel Quiet
Test-NetConnection -ComputerName 192.168.21.131 -Port 4102 -InformationLevel Quiet
Test-NetConnection -ComputerName 192.168.21.131 -Port 4200 -InformationLevel Quiet

# HTTP checks
Invoke-WebRequest -Uri "http://192.168.21.131:4100/readyz" -UseBasicParsing
Invoke-WebRequest -Uri "http://192.168.21.131:4101/readyz" -UseBasicParsing
Invoke-WebRequest -Uri "http://192.168.21.131:4102/readyz" -UseBasicParsing
Invoke-WebRequest -Uri "http://192.168.21.131:4200/matrix/check" -UseBasicParsing

# Expected to fail: the dashboard binds to loopback only
Test-NetConnection -ComputerName 192.168.21.131 -Port 8080 -InformationLevel Quiet
```

## Why some endpoints are not reachable

- **Dashboard (`127.0.0.1:8080`)**: Lithium binds the admin interface to
  loopback by default. Open an SSH tunnel from Windows:

  ```powershell
  ssh -L 8080:127.0.0.1:8080 mahyar@192.168.21.131
  ```

  Then open `http://127.0.0.1:8080/` locally. Do not set
  `allow_public_bind = true` without a TLS reverse proxy in front of it.

- **Native and Compose applications**: these listen on `0.0.0.0` for the port
  configured on the application, so the VM's IP address is reachable if the
  host firewall and network allow it. The fixtures pass `0.0.0.0:<port>:3000`
  in Compose.
- **Dockerfile applications**: Lithium publishes the configured port as
  `127.0.0.1:<port>:<port>` on the VM. Direct access from Windows is blocked
  by design. Use an SSH tunnel (`ssh -L 4103:127.0.0.1:4103
  mahyar@192.168.21.131`) or put the application behind Caddy with a domain.
  Compose applications can publish on their configured address because the
  Compose file controls `ports`.
- **Static applications**: a release is only served when Caddy integration is
  enabled and a domain is added. With Caddy disabled the deployment still
  succeeds and updates the `current` release link, but nothing is served over
  HTTP.

## Troubleshooting

| Symptom | Check |
| ------- | ----- |
| TCP port closed from Windows | Run `ss -ltnp` on the VM; check that the application listens on `0.0.0.0`, not only `127.0.0.1`. Check VM and host firewalls. |
| Connection works on VM loopback, fails from Windows | The application or runtime binds loopback only. Use a tunnel or a Caddy domain. |
| Compose app reachable, internal services not | Internal services have no published host port by design. Only the application port is exposed. |
| Dockerfile app not reachable | It is published on `127.0.0.1` on the VM. Use an SSH tunnel or Caddy. |
| Dashboard not reachable | Expected without a tunnel; it binds `127.0.0.1:8080`. |
| Static site returns 404 or nothing | Enable Caddy, add a domain for the app, and verify the domain resolves to the VM. |

Related: [Acceptance testing](acceptance.md), [Application services](../deployment/application-services.md).
