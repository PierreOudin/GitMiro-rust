# GM-98 progress (incomplete)

`push_local_preview` reads the current branch and its exact object ID, checks
an exact `refs/heads/` destination, resolves the single effective push URL and
returns it redacted with branch and remote snapshot tokens. Its remote state is
always `unknown`: it does not contact the server. It refuses URLs that would
undergo another `insteadOf` rewrite when passed directly to Git.
It also refuses mirror remotes and remotes selecting a custom VCS helper.

`push_observe_remote` explicitly queries the effective push URL and exact ref
using `ls-remote`, through the shared network slot. It checks the snapshots
before and after and distinguishes an empty successful answer from an error.
It does not yet produce a server-held confirmation token. An external program
can change and restore Git configuration between checks, so the observation
must not yet authorize a push: the invocation must first be pinned to the
verified destination under that race.

`push_analyze_graph` compares two local IDs, disables replace refs, refuses
shallow repositories and graft files, and reports the count and first 50 IDs
reachable from the supplied remote ID but not the source. It does not prove
that the supplied ID was observed on the server or protect against changes to
shallow/graft files by another process during analysis. It is not yet a push
authorization.

Graph commands set `GIT_NO_LAZY_FETCH=1` and an empty Git transport allow-list
so missing promisor objects cannot cause an implicit fetch, including with a
Git version that ignores the first setting. A Windows test with a local
promisor repository confirmed the missing commit was not downloaded.

Windows: `cargo clippy --all-targets -- -D warnings` and the three
`push::tests` passed. This is preparation; it is not an authorization to push.
Safe execution and leases,
upstream opt-in, concurrency, cancellation, full tests and the GM-98 backend
documentation remain to be implemented. Git 2.39.5 and WSL Rust checks remain
to be run.
