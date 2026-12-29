# Command line

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success. |
| 1 | sorocov ran and a check failed: `cargo test` failed under `sorocov test`, or coverage is below `--fail-under`. |
| 2 | The arguments or inputs are wrong: an unknown flag, a file that can't be read or written, or a map or events file that isn't valid JSON. |

CI scripts can tell "coverage dropped" (1) apart from "the job is misconfigured" (2).
