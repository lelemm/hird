# P454 follow-up

- **Status:** Proposed

**Recover a missing WSL move record after an offline YAAC import.** *Proposed (owner request).* On an explicit update, copy the legacy Windows record only when it names the running hub and Windows HIRD already selects the matching WSL route. Preserve the source, never overwrite the HIRD record, and refuse to run Setup against a staged bridge path.

## Reasoning

A migrated WSL hub could attach correctly but could not update from Android because Windows HIRD lacked the record.

## Docs

[17](../17-updates.md#windows-and-wsl-hosts)
