# Clean Windows x86-64 checklist

1. Prepare separate Windows 10 and Windows 11 x64 systems, including Enterprise LTSC, without development tools. Use a standard account.
2. Copy the executable and its checksum to an empty writable directory. Record the OS build and verify SHA-256. Run offline.
3. Run `--help` and `info`. Launch the TUI and exercise first-launch help, menu navigation, Tab, details, Escape and Q. Confirm normal console input and cursor behavior after exit.
4. Run `cpu --full --duration 100 --samples 2` on Intel and AMD systems covering no AVX2, AVX2-only and AVX-512. Confirm unsupported instruction sets are skipped.
5. Run `ram --duration 100 --samples 2 --threads 4 --integrity`. Confirm that systems with insufficient memory skip unsupported working sets.
6. On separate HDD, SATA SSD and NVMe drives, open a dedicated writable directory on the selected drive and run `rustbench storage --drive (Get-Location).Path --duration 100 --samples 2` in PowerShell, then repeat with `--direct`. Verify mode labels, cleanup, and an unchanged sentinel file.
7. Cancel a long CLI and TUI run. Confirm CLI status 130, no history entry for the cancelled run, and removal of the temporary storage file.
8. Export JSON, CSV and HTML. Open HTML offline. Compare a compatible pair and confirm a mismatched I/O mode or version is rejected when there are no comparable rows.
9. Run in portable mode and confirm history is stored beside the copied executable. Repeat with a read-only data directory and check that errors are visible.
10. Before declaring GPU support, repeat on AMD, NVIDIA and Intel with Vulkan and DirectX 12, with and without timestamp queries and FP16. This remains a release gate.
