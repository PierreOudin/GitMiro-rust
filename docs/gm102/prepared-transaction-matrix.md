# GM-102 prepared reference transaction probes

Probe: `probe-prepared-ref-transaction.py` (binary pipes; no personal Git configuration is changed).

| Git | Object format | Ref backend | Start / prepare | `symbolic-ref` after prepare | Concurrent `update-ref` | Abort preserves state and releases lock |
| --- | --- | --- | --- | --- | --- | --- |
| Windows 2.51.0 | SHA-1 | files | Pass | Refused by lock | Refused by lock | Pass |
| Windows 2.51.0 | SHA-256 | files | Pass | Refused by lock | Refused by lock | Pass |
| Windows 2.51.0 | SHA-1 | reftable | Pass | Refused by lock | Refused by lock | Pass |
| WSL 2.43.0 | SHA-1 | files | Pass | Refused by lock | Refused by lock | Pass |
| WSL 2.43.0 | SHA-256 | files | Pass | Refused by lock | Refused by lock | Pass |
| WSL 2.43.0 | reftable | Unsupported | `git init --ref-format=reftable` is not recognized | — | — | — |

The probe creates a temporary repository, sends `start`, `option no-deref`, the CAS update, and `prepare` through the retained child process. It tries both competing Git clients before sending `abort`; it then confirms the ref is still absent and that a fresh create can acquire the lock. The user-facing app guarantees apply to Git clients respecting these repository locks. Direct edits of internal files and unprotected namespaces are outside the observed guarantee.

Earlier scenario probes in `ref-types-windows-git-2.51.txt` and `ref-types-wsl-git-2.43.txt` cover direct refs, symbolic refs and the observed `symref-verify` incompatibility. Docker was unavailable for the Git 2.39.5 rerun.
