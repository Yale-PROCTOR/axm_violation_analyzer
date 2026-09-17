## AXM Violation Analyzer

> Pointer aliasing discipline repair

Produces an instrumented binary to allow for dynamic analysis of AXM violations.

Generates structured reports to the location specified by the `ANALYZER_LOG_FILE` env var (default: `"AXM_ANALYSIS.jsonl"`).

### Running the Analyzer

To run the tool on a cargo project, use:
```
./run.sh <CARGO_PROJECT_DIR>
```
