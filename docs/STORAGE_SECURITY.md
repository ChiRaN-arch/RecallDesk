# Managed metadata storage security design

## What M2 currently does

`default_database_path()` returns a per-user data location. It does not create a directory, set an ACL, verify owner identity, or encrypt anything. `Database::open` accepts an explicitly supplied path whose parent exists, checks the directory chain for links/reparse points before canonicalizing, and creates the database and lock file with inherited operating-system permissions. The generic API does not modify directory permissions. It rejects database and lock-file reparse points observed during its checks. These checks have replacement races and do not establish a security sandbox.

This is adequate for an explicitly provisioned private local directory and ordinary cooperating use. Production desktop integration must provision and verify protected managed storage first. Do not automatically tighten permissions on existing or arbitrary caller-supplied directories.

## Windows provisioning contract

M3.1 avoids provisioning personal metadata files entirely: its desktop service uses a capped in-memory database with memory-only SQLite temporary work. This does not activate persistent storage or encrypt RAM/paging/dumps. Only non-sensitive synthetic demo files use owned temporary directories. See the [prototype lifecycle and verification](DESKTOP_PROTOTYPE.md).

M4.A adds a reusable `ManagedStorage` API for isolated provisioning. It validates application-specific absolute paths and ancestor chains, rejects reparse points and unknown existing directories, requires a private application marker, and fails closed. Windows provisioning creates a protected private DACL for the current user and SYSTEM. Unix provisioning creates mode `0700` storage and verifies existing mode `0700`-equivalent ownership. Existing storage is never broadened or recursively repaired. Production persistence remains disabled until separate approval.

1. Obtain the current process user SID and Windows LocalAppData known-folder location. Create only a dedicated RecallDesk data directory; do not grant administrator privileges or trust an unvalidated environment override as a permission boundary.
2. For a new directory, supply its security descriptor at creation, using a protected DACL with inheritable object/container ACEs granting the current user and SYSTEM full control. Explicitly decide any administrator/backup access policy. Do not create a broadly accessible directory and repair it afterward, which leaves an exposure window.
3. If the directory already exists, verify ownership, DACL, local filesystem support and every ancestor's reparse behavior. Refuse automatic adoption on ambiguity. A separately authorized migration/repair operation must preserve data and must never recurse into arbitrary user-selected folders.
4. Ensure database, WAL, SHM, lock, temporary databases and backups inherit the private policy or are created with equivalent explicit descriptors. Verify existing children before use; securing a directory alone does not repair pre-existing files. Keep SQLite-consistent backups in the same security boundary.
5. Use handle-based inspection and stable file identity where needed to address check/open replacement and hard-link aliases. Current sidecar locking only coordinates cooperating callers using the same lock path; database hard-link aliases and direct SQLite clients remain unsupported. Do not open one live database through multiple aliases or non-cooperating tools.

Use the Windows security APIs with narrowly reviewed ownership and descriptor lifetimes. Do not implement production ACL management by invoking a shell. Add isolated tests for a second user identity where available, inheritance on SQLite sidecars/backups, protected-directory creation, owner mismatch, pre-existing files, reparse replacement and failure cleanup. Existing ACL tests only deny access on synthetic fixtures and restore their permissions; they do not verify a production managed-storage ACL.

## Cross-platform and operational requirements

On Unix, create the managed directory with mode 0700 and private files with mode 0600 at creation, then verify existing ownership and permissions without changing unrelated directories. This design has not been tested on Unix in this review.

SQLite metadata is not encrypted. Logical deletion, orphan purging, WAL checkpointing, and deleting a root do not promise forensic erasure; filesystem snapshots, backups and freed pages may retain data. OS access controls do not protect against the current user, privileged administrators, malware in the same account or offline disk access. Encryption requires a separate explicit design.

## M5.F content-storage review

The desktop content-search prototype still uses a capped in-memory SQLite database and synthetic demo content only. Persistent `Database::open` may create the versioned content schema, but content mutation and search remain disabled for that constructor. `ManagedStorage` is not provisioned or activated by the desktop service. Do not treat the default database path, an existing parent directory, or the database's advisory lock as a private-storage guarantee.

Persistent metadata uses SQLite WAL. The current database open path does not provision or verify a protected directory or the permissions of the database, `-wal`, `-shm`, `.lock`, backup, or temporary files. They depend on the caller's directory and platform inheritance behavior. Direct SQLite clients and database aliases remain unsupported; WAL checkpointing is not a deletion or sanitization boundary. Before any future persistent content activation, storage provisioning and sidecar/backup inheritance must be separately designed and verified.

Content-source and FTS-trigger deletion on root removal, orphan purging, replacement, or in-memory database disposal is logical deletion only. SQLite transactions make source/segment/FTS changes atomic, but neither trigger deletion nor reuse of freed pages guarantees overwrite. Recovery from synthetic publication interruption is rollback and, if necessary, discarding and recreating the disposable in-memory demo. Persistent FTS mismatch currently fails closed during database open; automatic rebuild or repair of persistent user data is intentionally not performed. These behaviors do not provide forensic erasure from filesystem snapshots, backups, RAM, paging files, or crash dumps.

The library does not log by default. Errors and opt-in scanner observers can contain sensitive paths; ordinary application logs should record operation/error codes and session IDs, with path disclosure available only through explicit diagnostics. Database application IDs distinguish file formats, not authenticity or tamper resistance.
