# GM-98: expanded push URL double rewrite probe

Run `bash docs/gm98/probe-double-rewrite.sh` using Git Bash or WSL. The probe
uses only temporary local bare repositories and deletes them on exit.

On Git 2.51.0.windows.1 and Git 2.43.0 (WSL), `remote get-url --push`
returned the first rewritten URL. A push to the named remote reached that
repository, while `ls-remote` given the expanded URL applied another
`insteadOf` rewrite and queried a different repository. Both runs passed.

Consequently, a successful query of an expanded URL alone does not prove that
it queried the actual push destination. GM-98 still needs a mechanism that
establishes that correspondence, or rejects ambiguous configurations.
