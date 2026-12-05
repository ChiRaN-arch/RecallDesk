import { useEffect, useRef, useState } from "react";
import {
  Archive,
  AudioLines,
  ChevronRight,
  Code2,
  Database,
  FileImage,
  FileText,
  Film,
  Folder,
  FolderPlus,
  HardDrive,
  Info,
  LoaderCircle,
  MoreHorizontal,
  PanelRight,
  Search,
  Settings,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import { api, userError } from "./desktop/api";
import { loadPreferences, savePreferences } from "./desktop/preferences";
import { useDesktop } from "./desktop/useDesktop";
import { useSearch } from "./desktop/useSearch";
import type {
  FileRecord,
  Filters,
  Preferences,
  SearchMode,
  Screen,
  Snapshot,
} from "./desktop/types";
import { Details, Results } from "./components/Results";
import {
  Folders,
  IndexDashboard,
  SettingsPanel,
} from "./components/Management";
import { ScanProgress } from "./components/ScanProgress";
import "./App.css";
const categories = [
  ["all", "All files", HardDrive],
  ["documents", "Documents", FileText],
  ["images", "Images", FileImage],
  ["audio", "Audio", AudioLines],
  ["video", "Video", Film],
  ["code", "Code", Code2],
  ["archives", "Archives", Archive],
  ["other", "Other", MoreHorizontal],
] as const;
export default function App() {
  const [screen, setScreen] = useState<Screen>("Search");
  const [preferences, setPreferences] = useState(loadPreferences);
  const [text, setText] = useState("");
  const [searchMode, setSearchMode] = useState<SearchMode>("filename");
  const [offset, setOffset] = useState(0);
  const [filters, setFilters] = useState<Filters>(() => ({
    category: "all",
    extension: "",
    size: "any",
    modified: "",
    rootId: null,
    sort: preferences.sort,
  }));
  const [selected, setSelected] = useState<FileRecord | null>(null);
  const [details, setDetails] = useState(false);
  const [help, setHelp] = useState(false);
  const [confirmation, setConfirmation] = useState<{
    label: string;
    run: () => Promise<Snapshot>;
  } | null>(null);
  const [message, setMessage] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  const desktop = useDesktop();
  const snapshot = desktop.snapshot;
  const scanning = snapshot?.scan.state === "running";
  const blocked = desktop.busy || !!scanning || !snapshot?.ready;
  const search = useSearch(
    text,
    filters,
    offset,
    preferences,
    searchMode,
    snapshot?.generation,
    blocked || screen !== "Search",
  );
  const currentSelected =
    search.page?.results.find((r) => r.id === selected?.id) || null;
  function filter(patch: Partial<Filters>) {
    setFilters((old) => ({ ...old, ...patch }));
    setOffset(0);
    setSelected(null);
  }
  function focusSearch() {
    setScreen("Search");
    setTimeout(() => input.current?.focus(), 0);
  }
  function action(run: () => Promise<Snapshot>) {
    setSelected(null);
    setDetails(false);
    setMessage("");
    void desktop.action(run);
  }
  function choose(file: FileRecord, open = false) {
    setSelected(file);
    if (open) setDetails(true);
  }
  function changePreferences(patch: Partial<Preferences>) {
    setPreferences((p) => ({ ...p, ...patch }));
    setOffset(0);
    if (patch.sort) filter({ sort: patch.sort });
  }
  useEffect(() => {
    savePreferences(preferences);
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const update = () => {
      document.documentElement.dataset.theme =
        preferences.theme === "system"
          ? media.matches
            ? "dark"
            : "light"
          : preferences.theme;
    };
    update();
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  }, [preferences]);
  useEffect(() => {
    const handle = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        focusSearch();
      }
      if (e.key === "Escape") {
        setHelp(false);
        setConfirmation(null);
        setDetails(false);
        (document.activeElement as HTMLElement | null)?.blur();
      }
    };
    window.addEventListener("keydown", handle);
    return () => window.removeEventListener("keydown", handle);
  }, []);
  useEffect(() => {
    if (confirmation) dialog.current?.showModal();
  }, [confirmation]);
  useEffect(() => {
    setOffset(0);
    setSelected(null);
    if (
      filters.rootId !== null &&
      snapshot &&
      !snapshot.roots.some((root) => root.id === filters.rootId && root.enabled)
    ) {
      setFilters((old) => ({ ...old, rootId: null }));
      setOffset(0);
      setSelected(null);
    }
  }, [snapshot?.generation, filters.rootId]);
  useEffect(() => {
    if (!snapshot?.demoLoaded && searchMode === "content") {
      setSearchMode("filename");
    }
  }, [snapshot?.demoLoaded, searchMode]);
  async function copyPath() {
    if (!currentSelected || !snapshot) return;
    try {
      const file = await api.metadata(currentSelected.id, snapshot.generation);
      await navigator.clipboard.writeText(file.displayPath);
      setMessage("Display path copied.");
    } catch (error) {
      setMessage(userError(error).message);
    }
  }
  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand">
          <span className="brand-mark">
            <Search size={21} />
          </span>
          <span>
            RecallDesk
            <span className="brand-caption">YOUR LOCAL WORKSPACE</span>
          </span>
        </div>
        <div className="workspace-label">WORKSPACE</div>
        <nav aria-label="Main navigation">
          {(
            [
              ["Search", Search],
              ["Folders", Folder],
              ["Index", Database],
              ["Settings", Settings],
            ] as const
          ).map(([name, Icon]) => (
            <button
              key={name}
              className={`nav-item ${screen === name ? "active" : ""}`}
              onClick={() => setScreen(name)}
              aria-current={screen === name ? "page" : undefined}
            >
              <Icon size={18} />
              {name}
              {name === "Search" && <kbd>Ctrl K</kbd>}
            </button>
          ))}
        </nav>
        <div className="sidebar-bottom">
          <div className="privacy-mark">
            <ShieldCheck size={17} />
            <span>
              On your device.
              <br />
              <small>Always in your control.</small>
            </span>
          </div>
          <span className="version">0.1.0-dev · Apache-2.0</span>
        </div>
      </aside>
      <div className="workspace">
        <header className="topbar">
          <div>
            <span className="muted">Workspace</span>
            <ChevronRight size={13} />
            <span>{screen}</span>
          </div>
          <span className="prototype">
            <span /> Prototype Mode
          </span>
        </header>
        <main className="main-content">
          <div className="page-heading">
            <div>
              <p className="eyebrow">
                Local-first AI Search · Filename prototype
              </p>
              <h1>
                {screen === "Search"
                  ? "Your files. A little closer."
                  : screen === "Folders"
                    ? "Choose what belongs here."
                    : screen === "Index"
                      ? "A clear view of your index."
                      : "Make it feel like home."}
              </h1>
              <p className="subtitle">
                {screen === "Search"
                  ? searchMode === "content"
                    ? "Search generated text in the isolated synthetic demo."
                    : "Find filenames and metadata without sending anything away."
                  : screen === "Folders"
                    ? "Only folders you select. Only scanned when you say so."
                    : screen === "Index"
                      ? "Real observations, held in memory for this session."
                      : "A few thoughtful defaults. No accounts, no cloud, no noise."}
              </p>
            </div>
            {screen === "Search" && (
              <button
                className="icon-button details-toggle"
                aria-label="Toggle details"
                onClick={() => setDetails(!details)}
                disabled={!currentSelected}
              >
                <PanelRight size={19} />
              </button>
            )}
          </div>
          {(desktop.error || search.error) && (
            <div className="error-banner" role="alert">
              <Info size={16} />
              <span>{(desktop.error || search.error)?.message}</span>
              {desktop.error && (
                <button
                  aria-label="Dismiss error"
                  className="icon-button"
                  onClick={desktop.dismissError}
                >
                  <X size={14} />
                </button>
              )}
            </div>
          )}
          {snapshot?.scan && (
            <ScanProgress
              scan={snapshot.scan}
              cancel={() =>
                void api
                  .cancelScan()
                  .catch((e) => setMessage(userError(e).message))
              }
            />
          )}
          {screen === "Search" && (
            <>
              <div className="search-box">
                <Search size={22} />
                <input
                  ref={input}
                  aria-label="Search files"
                  placeholder={
                    searchMode === "content"
                      ? "Search synthetic demo contents…"
                      : "Search your files…"
                  }
                  autoComplete="off"
                  spellCheck={false}
                  value={text}
                  maxLength={4096}
                  onChange={(e) => {
                    setText(e.target.value);
                    setOffset(0);
                    setSelected(null);
                  }}
                />
                {text && (
                  <button
                    className="icon-button"
                    aria-label="Clear search"
                    onClick={() => {
                      setText("");
                      setOffset(0);
                      input.current?.focus();
                    }}
                  >
                    <X size={16} />
                  </button>
                )}
                <kbd>Ctrl K</kbd>
                <button
                  className="icon-button"
                  aria-label="Advanced search help"
                  onClick={() => setHelp(!help)}
                >
                  <SlidersHorizontal size={18} />
                </button>
              </div>
              {help && (
                <section className="help-panel">
                  <strong>More precise, still local.</strong>
                  <p>
                    <code>assignment ext:pdf</code> ·{" "}
                    <code>"Java Assignment"</code> ·{" "}
                    <code>path:university</code> · <code>size:&gt;10MB</code> ·{" "}
                    <code>modified:today</code>
                  </p>
                  <p className="tiny muted">
                    Quoted phrases are literal. Dates use your current fixed UTC
                    offset. Toolbar options override extension, root, sort and
                    page settings; size and date restrictions intersect. Typo
                    search accepts one unquoted filename token.
                  </p>
                </section>
              )}
              <div
                className="search-mode-switch"
                role="group"
                aria-label="Search mode"
              >
                <button
                  type="button"
                  aria-pressed={searchMode === "filename"}
                  className={searchMode === "filename" ? "active" : ""}
                  onClick={() => setSearchMode("filename")}
                >
                  Filename & metadata
                </button>
                <button
                  type="button"
                  aria-pressed={searchMode === "content"}
                  className={searchMode === "content" ? "active" : ""}
                  disabled={!snapshot?.demoLoaded}
                  title={
                    snapshot?.demoLoaded
                      ? "Search generated text in the isolated synthetic demo."
                      : "Full-text search is currently limited to the synthetic demo."
                  }
                  onClick={() => {
                    filter({ modified: "", sort: "relevance" });
                    setSearchMode("content");
                  }}
                >
                  Demo content
                </button>
                <span>
                  {searchMode === "content"
                    ? "Synthetic content only · no selected-folder contents"
                    : "Filename & stored metadata only"}
                </span>
              </div>
              <div className="category-tabs" aria-label="File categories">
                {categories.map(([value, label, Icon]) => (
                  <button
                    key={value}
                    className={filters.category === value ? "active" : ""}
                    disabled={value === "other"}
                    title={
                      value === "other"
                        ? "Other requires extension exclusions not supported by this prototype."
                        : `${label}: extension-based metadata filter`
                    }
                    aria-pressed={filters.category === value}
                    onClick={() => filter({ category: value, extension: "" })}
                  >
                    <Icon size={15} />
                    {label}
                  </button>
                ))}
              </div>
              <div className="filter-toolbar">
                <select
                  aria-label="Folder filter"
                  value={filters.rootId ?? ""}
                  onChange={(e) =>
                    filter({
                      rootId: e.target.value ? Number(e.target.value) : null,
                    })
                  }
                >
                  <option value="">All enabled folders</option>
                  {snapshot?.roots
                    .filter((r) => r.enabled)
                    .map((r) => (
                      <option key={r.id} value={r.id}>
                        {r.displayPath}
                      </option>
                    ))}
                </select>
                <input
                  aria-label="Extension filter"
                  placeholder="Extension"
                  maxLength={32}
                  value={filters.extension}
                  onChange={(e) =>
                    filter({ extension: e.target.value, category: "all" })
                  }
                />
                <select
                  aria-label="File size filter"
                  value={filters.size}
                  onChange={(e) => filter({ size: e.target.value })}
                >
                  <option value="any">Any size</option>
                  <option value="small">≤ 1 MB</option>
                  <option value="medium">1–100 MB</option>
                  <option value="large">&gt; 100 MB</option>
                </select>
                <input
                  type="date"
                  aria-label="Modification date filter"
                  disabled={searchMode === "content"}
                  value={filters.modified}
                  onChange={(e) => filter({ modified: e.target.value })}
                />
                <select
                  className="sort-select"
                  aria-label="Sort results"
                  disabled={searchMode === "content"}
                  value={filters.sort}
                  onChange={(e) => filter({ sort: e.target.value })}
                >
                  <option value="relevance">Relevance</option>
                  <option value="name">Filename</option>
                  <option value="size">Largest first</option>
                  <option value="modified">Recently modified</option>
                </select>
              </div>
              {!snapshot?.records && !text && !scanning && (
                <div className="onboarding">
                  <div>
                    <Sparkles size={19} />
                    <span>
                      <strong>Your workspace starts with a choice.</strong>
                      <small>
                        Try 96 synthetic files, or select a folder and start a
                        manual scan.
                      </small>
                    </span>
                  </div>
                  <div>
                    <button
                      className="button"
                      disabled={blocked || !!snapshot?.roots.length}
                      onClick={() => action(api.loadDemo)}
                    >
                      Load demo
                    </button>
                    <button
                      className="button primary"
                      disabled={blocked}
                      onClick={() => {
                        setScreen("Folders");
                        action(api.selectFolder);
                      }}
                    >
                      <FolderPlus size={15} /> Add folder
                    </button>
                  </div>
                </div>
              )}
              <div className="results-layout">
                <Results
                  page={search.page}
                  mode={searchMode}
                  pending={search.pending}
                  selected={currentSelected?.id || null}
                  select={choose}
                  details={details && !!currentSelected}
                  offset={offset}
                  limit={preferences.limit}
                  paginate={setOffset}
                  focusSearch={focusSearch}
                />
                {details && currentSelected && (
                  <Details
                    file={currentSelected}
                    close={() => setDetails(false)}
                    copy={() => void copyPath()}
                  />
                )}
              </div>
            </>
          )}
          {screen === "Folders" && (
            <Folders
              snapshot={snapshot}
              blocked={blocked}
              action={action}
              confirm={setConfirmation}
            />
          )}
          {screen === "Index" && (
            <IndexDashboard
              snapshot={snapshot}
              blocked={blocked}
              working={desktop.busy || (!!scanning && !!snapshot?.ready)}
              action={action}
              confirm={setConfirmation}
            />
          )}
          {screen === "Settings" && (
            <SettingsPanel
              preferences={preferences}
              change={changePreferences}
            />
          )}
        </main>
        <footer className="statusbar" role="status">
          <span>
            <span className={`status-dot ${snapshot?.ready ? "ready" : ""}`} />
            {desktop.busy ? (
              <>
                <LoaderCircle size={12} className="spin" /> Working
              </>
            ) : scanning ? (
              "Scanning · search paused"
            ) : snapshot?.ready ? (
              "Local worker ready"
            ) : (
              "Connecting to desktop"
            )}
          </span>
          <span>
            {message ||
              (search.page
                ? `${search.page.backendMs.toFixed(1)} ms backend · ${search.elapsed.toFixed(1)} ms response · Last observed metadata`
                : "Session-only · No file contents read")}
          </span>
          <span>
            <ShieldCheck size={12} /> Private by design
          </span>
        </footer>
      </div>
      {confirmation && (
        <dialog
          ref={dialog}
          onCancel={() => setConfirmation(null)}
          aria-labelledby="confirm-title"
          className="confirm-dialog"
        >
          <Trash2 size={25} />
          <h2 id="confirm-title">Confirm metadata removal</h2>
          <p>{confirmation.label}</p>
          <div>
            <button
              autoFocus
              className="button"
              onClick={() => setConfirmation(null)}
            >
              Keep metadata
            </button>
            <button
              className="button danger"
              onClick={() => {
                const run = confirmation.run;
                setConfirmation(null);
                action(run);
              }}
            >
              Confirm removal
            </button>
          </div>
        </dialog>
      )}
    </div>
  );
}
