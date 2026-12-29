# Report formats

`sorocov report --format <format>` writes one of:

| Format | For |
|---|---|
| `summary` (default) | Reading in a terminal or CI log. |
| `lcov` | Codecov, Coveralls, editors, `genhtml`. |
| `json` | Scripts and [sorocov-web](https://github.com/sorocov-labs/sorocov-web). |
| `markdown` | Pull request comments and GitHub job summaries. |

## `summary`

```text
counter/src/lib.rs: 25/33 lines (75.8%)
  not covered: 33, 51-55, 57-58
total: 25/33 lines (75.8%)
```

With more than one file, a table of files and percentages follows. `--sort coverage` puts the least covered file first. `--show-source` prints the uncovered lines themselves under each file, when the source is readable from where you run the report:

```text
  not covered: 33, 51-55, 57-58
       33 |             return Err(Error::ZeroStep);
```

## `markdown`

A table of files with lines hit and percentages, a total row, and the uncovered line ranges. In GitHub Actions (when `GITHUB_REPOSITORY` and `GITHUB_SHA` are set) each range links to `blob/<sha>/<file>#L<n>`. Paths are shown relative to `GITHUB_WORKSPACE`. The sorocov action writes this to the job summary.

## Thresholds

- `--fail-under N` fails (exit 1) when total line coverage is below N percent.
- `--fail-under-file N` fails when any single file is below N percent, and lists those files.

## `json`

One document for all `--map` files:

```json
{
  "sorocov_report": 1,
  "contracts": [
    {
      "map": "target/wasm32v1-none/coverage/counter.wasm.sorocov.json",
      "files": [
        {
          "path": "counter/src/lib.rs",
          "lines_hit": 25,
          "lines_total": 33,
          "percent": 75.75757575757575,
          "uncovered": [[33, 33], [51, 55], [57, 58]],
          "lines": { "17": true, "33": false }
        }
      ],
      "functions": [
        { "name": "increment", "blocks_hit": 9, "blocks_total": 11 }
      ],
      "total": { "lines_hit": 25, "lines_total": 33, "percent": 75.75757575757575 }
    }
  ],
  "total": { "lines_hit": 25, "lines_total": 33, "percent": 75.75757575757575 }
}
```

- `sorocov_report` is the format version. It changes only when a field is removed or changes meaning; new fields can appear at any time.
- `uncovered` lists inclusive line runs.
- `lines` has every line with code, keyed by line number as a string.
- `functions` counts basic blocks (probes), not lines.
- `percent` is unrounded; round it for display.
