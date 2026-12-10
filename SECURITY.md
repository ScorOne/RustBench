# Security

Use the repository's private vulnerability reporting feature when it is available. If it is unavailable, open a public issue asking for a private contact channel and omit exploit details, logs containing identifiers, and personal data.

Include the affected version, a brief description, and steps to observe the problem with test data. Redact local paths and machine details where they are unnecessary. Never attach a private key, certificate password, local benchmark history, or credential.

RustBench executes local benchmarks without elevation. Build and verify releases using the documented script. Optional signing uses the maintainer's Windows certificate store. A self-signed certificate is not evidence of public trust.

Terminal history and exported reports can contain machine hardware information and measurement data. Review exports before sharing them. The Windows ZIP contains the executable and documentation.

Hardware diagnostics query the local Windows System event log read-only and retain capped counts. Report exports may identify CPU and GPU models, driver information and measurements. Diagnostics create a private temporary benchmark file with exclusive creation and delete-on-close. The program performs no network uploads.

ADLX loads from System32. NVML also supports the documented NVSMI location under the Windows-supplied Program Files folder. These searches exclude the current directory and PATH. Diagnostic export omits the default temporary path when a file integrity check fails. The selected health volume is read-only and its path is omitted from exported findings.
