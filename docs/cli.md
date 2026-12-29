# Command line

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success. |
| 1 | sorocov ran and a check failed: `cargo test` failed under `sorocov test`, or coverage is below `--fail-under`. |
| 2 | The arguments or inputs are wrong: an unknown flag, a file that can't be read or written, or a map or events file that isn't valid JSON. |

CI scripts can tell "coverage dropped" (1) apart from "the job is misconfigured" (2).

## Shell completions

`sorocov completions <bash|zsh|fish|powershell|elvish>` prints a completion script.

```sh
# bash
sorocov completions bash > ~/.local/share/bash-completion/completions/sorocov
# zsh (any directory on $fpath)
sorocov completions zsh > ~/.zfunc/_sorocov
# fish
sorocov completions fish > ~/.config/fish/completions/sorocov.fish
```

## Version

`sorocov -V` prints the version. `sorocov --version` also prints the soroban-env-host versions the `sorocov test` patch has been checked against, for example `sorocov 0.1.0 (patches soroban-env-host 22-30)`. A host outside that range may still work; if it doesn't, `sorocov test` stops with an error naming the version.
