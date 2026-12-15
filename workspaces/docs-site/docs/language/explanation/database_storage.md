# Database storage and retention

Each logical record and revision has its own identity, even when two rows encode to the same bytes. The database can share one encoded payload between those rows without coupling their updates or deletions. A snapshot holds a selection of revisions, so replacing a row in the current view leaves an already acquired snapshot's row readable.

A composed family carries a closed Crumb description dictionary under `incan.std.db.schema/2`. A family with a single description can use its original descriptor. Both encode rows in the unsealed Crumb row profile. This lets a snapshot keep reading the rows selected by its own descriptor after a migration publishes another selection.

An index page in the `INCIDX/3` profile can point to shared payloads. The database also reads inline segment records. Compaction can move a live frame out of a partly released segment and reclaim the segment when its last holder releases it. Readers with a lease keep access to their original authenticated coordinates during that move. The persisted release queue preserves remaining collection work across process restarts.

A spooled database maps a temporary backing before its temporary name is released. The storage remains allocated for the lifetime of the last mapping or retained view. The placement therefore supports data that exceeds its owned-memory allowance within the process, while its mapped readers keep the same lifetime and publication rules.

The [database reference](../reference/stdlib/db.md) defines the operations and reports for acquisition, history, compaction, and release.
