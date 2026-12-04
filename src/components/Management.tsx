import {
  Check,
  Database,
  Folder,
  FolderPlus,
  Keyboard,
  Play,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import type { Preferences, Snapshot } from "../desktop/types";
import { api } from "../desktop/api";
type Action = (run: () => Promise<Snapshot>) => void;
type Confirm = (value: { label: string; run: () => Promise<Snapshot> }) => void;
export function Folders({
  snapshot,
  blocked,
  action,
  confirm,
}: {
  snapshot: Snapshot | null;
  blocked: boolean;
  action: Action;
  confirm: Confirm;
}) {
  return (
    <section className="management">
      <div className="section-row">
        <h2>
          Authorized folders{" "}
          <span className="count-badge">{snapshot?.roots.length || 0}</span>
        </h2>
        <button
          className="button primary"
          disabled={blocked || !!snapshot?.demoLoaded}
          title={
            snapshot?.demoLoaded
              ? "Unload the demo on the Index screen before selecting folders."
              : undefined
          }
          onClick={() => action(api.selectFolder)}
        >
          <FolderPlus size={16} /> Add folder
        </button>
      </div>
      <p className="muted">
        Selections last for this session. Sensitive-directory exclusions remain
        active, including for explicitly selected folders.
      </p>
      {snapshot?.roots.length ? (
        snapshot.roots.map((root) => (
          <article className="folder-row" key={root.id}>
            <Folder size={23} className="accent" />
            <div className="folder-description">
              <strong>{root.displayPath}</strong>
              <span>
                {root.synthetic ? "Synthetic sample · " : ""}
                {root.lastScan
                  ? `Last scan ${root.lastScan.state} · ${root.lastScan.committed} records committed`
                  : "Not scanned yet"}
              </span>
            </div>
            <button
              className={`toggle ${root.enabled ? "on" : ""}`}
              aria-label={`${root.enabled ? "Disable" : "Enable"} folder ${root.displayPath}`}
              aria-pressed={root.enabled}
              disabled={blocked}
              onClick={() =>
                action(() => api.setEnabled(root.id, !root.enabled))
              }
            >
              <span />
            </button>
            <button
              className="button small"
              disabled={blocked || !root.enabled}
              onClick={() => action(() => api.scan(root.id))}
            >
              <Play size={13} /> Scan
            </button>
            <button
              className="icon-button danger"
              aria-label={`Remove folder ${root.displayPath}`}
              disabled={blocked}
              onClick={() =>
                confirm({
                  label:
                    "Remove this folder’s indexed metadata? Original files will not be deleted.",
                  run: () => api.removeRoot(root.id),
                })
              }
            >
              <Trash2 size={16} />
            </button>
          </article>
        ))
      ) : (
        <div className="empty-state">
          <Folder size={34} />
          <h2>Start with one folder.</h2>
          <p>
            Choose a folder using the native picker. Adding it never starts a
            scan automatically.
          </p>
        </div>
      )}
    </section>
  );
}
export function IndexDashboard({
  snapshot,
  blocked,
  working,
  action,
  confirm,
}: {
  snapshot: Snapshot | null;
  blocked: boolean;
  working: boolean;
  action: Action;
  confirm: Confirm;
}) {
  return (
    <section className="management">
      <div className="metrics">
        {[
          ["Registered folders", snapshot?.roots.length || 0],
          [
            "Enabled folders",
            snapshot?.roots.filter((r) => r.enabled).length || 0,
          ],
          ["Stored metadata records", snapshot?.records || 0],
          ["Records committed · last scan", snapshot?.scan.committed || 0],
        ].map(([label, value]) => (
          <div key={label} className="metric">
            <span>{label}</span>
            <strong>{value.toLocaleString()}</strong>
          </div>
        ))}
      </div>
      <section className="settings-section">
        <h2>
          <Database size={18} /> Session-only storage
        </h2>
        <p>{snapshot?.storage || "Waiting for the desktop worker."}</p>
        <p className="muted">
          Metadata is not encrypted. Memory can appear in OS paging or crash
          dumps. Logical deletion is not forensic erasure. Selected folders and
          search history are never saved across restarts.
        </p>
        <div className="section-row">
          <span>
            Search{" "}
            {snapshot?.scan.state === "running"
              ? "paused during scan"
              : snapshot?.ready
                ? "available"
                : "unavailable"}{" "}
            · main database capped at 128 MiB
          </span>
          <span className="pill">{snapshot?.scan.state || "idle"}</span>
        </div>
      </section>
      <section className="settings-section">
        <div className="section-row">
          <div>
            <h2>Synthetic demonstration</h2>
            <p>
              Real SQLite search over temporary synthetic files, discovered by
              the real indexer.
            </p>
          </div>
          <button
            className="button"
            disabled={
              blocked || (!snapshot?.demoLoaded && !!snapshot?.roots.length)
            }
            title={
              !snapshot?.demoLoaded && snapshot?.roots.length
                ? "Reset or remove selected folders before loading the isolated demo."
                : undefined
            }
            onClick={() =>
              action(snapshot?.demoLoaded ? api.unloadDemo : api.loadDemo)
            }
          >
            {snapshot?.demoLoaded ? "Unload demo" : "Load demo"}
          </button>
        </div>
      </section>
      <section className="settings-section">
        <div className="section-row">
          <div>
            <h2>Reset prototype index</h2>
            <p>
              Remove session metadata and clean up RecallDesk’s own synthetic
              fixture.
            </p>
          </div>
          <button
            className="button danger"
            disabled={working}
            onClick={() =>
              confirm({
                label:
                  "Reset all prototype metadata and selected folders? Original user files will not be changed.",
                run: api.reset,
              })
            }
          >
            Reset index
          </button>
        </div>
      </section>
    </section>
  );
}
export function SettingsPanel({
  preferences,
  change,
}: {
  preferences: Preferences;
  change: (patch: Partial<Preferences>) => void;
}) {
  return (
    <section className="management">
      <section className="settings-section">
        <h2>Appearance</h2>
        <p className="muted">A familiar workspace, in your preferred light.</p>
        <div className="theme-choices">
          {(["light", "dark", "system"] as const).map((theme) => (
            <button
              className={`theme-choice ${preferences.theme === theme ? "chosen" : ""}`}
              key={theme}
              aria-pressed={preferences.theme === theme}
              onClick={() => change({ theme })}
            >
              <span className={`theme-preview ${theme}`}>
                <span />
                <span />
                <span />
              </span>
              <span>
                {theme[0].toUpperCase() + theme.slice(1)}
                {preferences.theme === theme && <Check size={14} />}
              </span>
            </button>
          ))}
        </div>
      </section>
      <section className="settings-section">
        <h2>Search preferences</h2>
        <label className="setting-row">
          <span>
            Debounce interval
            <small>Wait briefly after typing, then search.</small>
          </span>
          <select
            aria-label="Search debounce"
            value={preferences.debounce}
            onChange={(e) => change({ debounce: Number(e.target.value) })}
          >
            {[100, 150, 200, 250, 400, 600, 1000].map((n) => (
              <option key={n} value={n}>
                {n} ms
              </option>
            ))}
          </select>
        </label>
        <label className="setting-row">
          <span>
            Results per page
            <small>Pages stay within the bounded candidate pool.</small>
          </span>
          <select
            aria-label="Results per page"
            value={preferences.limit}
            onChange={(e) => change({ limit: Number(e.target.value) })}
          >
            {[10, 25, 50, 100].map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </select>
        </label>
        <label className="setting-row">
          <span>
            Default sort<small>Applied now and on the next launch.</small>
          </span>
          <select
            aria-label="Default sort"
            value={preferences.sort}
            onChange={(e) => change({ sort: e.target.value })}
          >
            <option value="relevance">Relevance</option>
            <option value="name">Filename</option>
            <option value="size">Size</option>
            <option value="modified">Modified</option>
          </select>
        </label>
        <label className="setting-row">
          <span>
            Typo matching
            <small>
              Heuristic, single-token filenames only. Not exhaustive.
            </small>
          </span>
          <input
            type="checkbox"
            aria-label="Enable typo matching"
            checked={preferences.fuzzy}
            onChange={(e) => change({ fuzzy: e.target.checked })}
          />
        </label>
      </section>
      <section className="settings-section about">
        <ShieldCheck size={24} />
        <h2>
          RecallDesk <span className="muted">0.1.0-dev</span>
        </h2>
        <p>Free and open source · Apache-2.0</p>
        <p className="muted">
          Local-first AI Search, starting with filenames. No accounts, uploads,
          telemetry or model downloads. Content search and AI inference are not
          implemented. This is a controlled development prototype.
        </p>
        <p className="tiny muted">
          <Keyboard size={13} /> Ctrl+K focuses search · ↑ ↓ selects results ·
          Enter shows metadata · Escape dismisses panels
        </p>
      </section>
    </section>
  );
}
