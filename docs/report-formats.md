# Report formats

`sorocov report --format <format>` writes one of:

| Format | For |
|---|---|
| `summary` (default) | Reading in a terminal or CI log. |
| `lcov` | Codecov, Coveralls, editors, `genhtml`. |
| `json` | Scripts and [sorocov-web](https://github.com/sorocov-labs/sorocov-web). |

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
