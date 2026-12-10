# Contributing

- Build with stable Rust and the pinned Windows GNU release recipe in the README. Keep the Cargo lockfile current.
- Run formatting, check, strict Clippy, tests, and a release build. Include the build target, workload settings and hardware class in benchmark change reviews.
- Treat changes to timed work, units, statistics, or workload identity as methodology changes. Preserve raw samples and document compatibility.
- Keep new work bounded and cancellable. Never use an existing file as storage benchmark data. Test error and cleanup paths as well as successful runs.
- Keep documentation, UI strings and source comments in English. Exclude local reports, history, builds, credentials and machine-identifying paths from submissions.
- Use synthetic fixtures for tests and label them as fixtures. Published reference data needs explicit provenance and comparable methodology.
