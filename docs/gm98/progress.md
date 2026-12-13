# GM-98 progress (incomplete)

`push_local_preview` reads the current branch and its exact object ID, checks
an exact `refs/heads/` destination, resolves the single effective push URL and
returns it redacted with branch and remote snapshot tokens. Its remote state is
always `unknown`: it does not contact the server. It refuses URLs that would
undergo another `insteadOf` rewrite when passed directly to Git.

Windows: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and
the two `push::tests` passed. This is only local preparation; it is not an
authorization to push. Server verification, safe execution and leases,
upstream opt-in, concurrency, cancellation, full tests and the GM-98 backend
documentation remain to be implemented. Git 2.39.5 and WSL Rust checks remain
to be run.
