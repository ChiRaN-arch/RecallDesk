import {
  Archive,
  AudioLines,
  ChevronLeft,
  ChevronRight,
  Code2,
  File,
  FileImage,
  FileText,
  Film,
  Info,
  Search,
  X,
  Copy,
} from "lucide-react";
import type { ReactNode } from "react";
import type { ContentCitation, FileRecord, Page } from "../desktop/types";
import { bytes, date, observed, fileCategory } from "../desktop/format";
export function FileIcon({ extension }: { extension: string | null }) {
  const ext = extension?.toLowerCase() || "";
  const Icon = ["png", "jpg", "jpeg", "gif", "svg", "webp"].includes(ext)
    ? FileImage
    : ["rs", "ts", "tsx", "js", "py", "java", "cpp"].includes(ext)
      ? Code2
      : ["mp3", "wav", "flac", "ogg"].includes(ext)
        ? AudioLines
        : ["mp4", "mov", "mkv", "webm"].includes(ext)
          ? Film
          : ["zip", "gz", "tar", "7z", "rar"].includes(ext)
            ? Archive
            : ["pdf", "txt", "md", "docx"].includes(ext)
              ? FileText
              : File;
  return (
    <span
      className={`file-icon file-${Icon === FileImage ? "image" : Icon === Code2 ? "code" : Icon === AudioLines ? "audio" : Icon === Film ? "video" : "document"}`}
    >
      <Icon size={21} strokeWidth={1.6} />
    </span>
  );
}
function HighlightedSnippet({ citation }: { citation: ContentCitation }) {
  const characters = Array.from(citation.snippet);
  const parts: ReactNode[] = [];
  let cursor = 0;
  for (const [index, highlight] of citation.highlights.entries()) {
    if (
      !Number.isInteger(highlight.startChar) ||
      !Number.isInteger(highlight.endChar) ||
      highlight.startChar < cursor ||
      highlight.endChar <= highlight.startChar ||
      highlight.endChar > characters.length
    )
      continue;
    if (highlight.startChar > cursor) {
      parts.push(
        <span key={`text-${index}`}>
          {characters.slice(cursor, highlight.startChar).join("")}
        </span>,
      );
    }
    parts.push(
      <mark key={`match-${index}`}>
        {characters.slice(highlight.startChar, highlight.endChar).join("")}
      </mark>,
    );
    cursor = highlight.endChar;
  }
  if (cursor < characters.length) {
    parts.push(<span key="tail">{characters.slice(cursor).join("")}</span>);
  }
  return <>{parts}</>;
}
export function Results({
  page,
  pending,
  mode = "filename",
  selected,
  select,
  details,
  offset,
  limit,
  paginate,
  focusSearch,
}: {
  page: Page | null;
  pending: boolean;
  mode?: "filename" | "content";
  selected: string | null;
  select: (file: FileRecord, details?: boolean) => void;
  details: boolean;
  offset: number;
  limit: number;
  paginate: (offset: number) => void;
  focusSearch: () => void;
}) {
  const rows = page?.results || [];
  const contentMode = mode === "content" || page?.mode === "content";
  return (
    <section
      className={`results ${details ? "with-details" : ""}`}
      aria-label="Search results"
      aria-busy={pending}
    >
      <div className="result-summary" role="status">
        <span>
          {pending
            ? contentMode
              ? "Searching synthetic demo content…"
              : "Searching your session index…"
            : page
              ? `${rows.length} results shown${page.hasMore ? " · more in this candidate pool" : ""}`
              : "Your session workspace"}
        </span>
        <span className="muted tiny">
          {contentMode
            ? "Synthetic full-text · LastObserved"
            : "Filename & metadata only"}
        </span>
      </div>
      {page?.state === "limited" && (
        <div className="notice">
          <Info size={16} />
          <span>
            Additional matching files may exist.{" "}
            {page.limits.includes("FuzzyHeuristic")
              ? "Typo matching is heuristic and not exhaustive."
              : "Retrieval reached a configured limit."}
          </span>
        </div>
      )}
      {page?.state === "cancelled" && (
        <div className="notice">
          Search cancelled. Any displayed results are partial.
        </div>
      )}
      {rows.length ? (
        <>
          <div className="table-heading">
            <span>FILE NAME</span>
            <span>SIZE</span>
            <span>MODIFIED</span>
          </div>
          <div
            role="listbox"
            aria-label="Files"
            className="result-list"
            tabIndex={0}
            onKeyDown={(event) => {
              if (!["ArrowDown", "ArrowUp", "Enter"].includes(event.key))
                return;
              event.preventDefault();
              const current = rows.findIndex((r) => r.id === selected);
              const next =
                event.key === "ArrowDown"
                  ? Math.min(rows.length - 1, current + 1)
                  : event.key === "ArrowUp"
                    ? Math.max(0, current - 1)
                    : Math.max(0, current);
              select(rows[next], event.key === "Enter");
            }}
            aria-activedescendant={selected ? `file-${selected}` : undefined}
          >
            {rows.map((row) => (
              <div
                id={`file-${row.id}`}
                key={row.id}
                role="option"
                aria-selected={selected === row.id}
                className={`result-row ${selected === row.id ? "selected" : ""}`}
                onClick={() => select(row)}
                onDoubleClick={() => select(row, true)}
              >
                <div className="file-cell">
                  <FileIcon extension={row.extension} />
                  <div className="file-label">
                    <div className="filename">
                      {row.filename}
                      {row.synthetic && <span className="mini-tag">DEMO</span>}
                    </div>
                    <div className="filepath" title={row.parent}>
                      {row.parent || "Selected root"}
                    </div>
                    <div className="match-reason">
                      {row.reason} <span>· Last observed</span>
                    </div>
                    {row.content?.citations.map((citation, index) => (
                      <div className="content-match" key={index}>
                        <div className="content-snippet">
                          <HighlightedSnippet citation={citation} />
                        </div>
                        <div className="content-location">
                          {citation.location.summary}
                          {row.content?.state === "partial" && (
                            <span className="partial-status">
                              {" "}
                              · Partial extraction
                            </span>
                          )}
                        </div>
                        {row.content?.state === "partial" &&
                          row.content?.warningSummary && (
                            <div className="content-warning">
                              {row.content?.warningSummary}
                            </div>
                          )}
                      </div>
                    ))}
                  </div>
                </div>
                <span className="size">{bytes(row.size)}</span>
                <span className="modified">{date(row.modifiedMs)}</span>
              </div>
            ))}
          </div>
          <footer className="pagination">
            <span>
              Page {Math.floor(offset / limit) + 1}{" "}
              <span className="muted">· within retrieved candidates</span>
            </span>
            <div>
              <button
                className="icon-button"
                aria-label="Previous page"
                disabled={offset === 0 || pending}
                onClick={() => paginate(Math.max(0, offset - limit))}
              >
                <ChevronLeft size={17} />
              </button>
              <button
                className="icon-button"
                aria-label="Next page"
                disabled={
                  !page?.hasMore ||
                  offset + limit > (page.mode === "content" ? 512 : 1024) ||
                  pending
                }
                onClick={() => paginate(offset + limit)}
              >
                <ChevronRight size={17} />
              </button>
            </div>
          </footer>
        </>
      ) : (
        <div className="empty-state">
          <span className="empty-icon">
            <Search size={29} strokeWidth={1.4} />
          </span>
          <h2>
            {pending
              ? contentMode
                ? "Searching synthetic demo content"
                : "Finding your files"
              : "A place for everything."}
          </h2>
          <p>
            {pending
              ? contentMode
                ? "Searching generated demo text; selected-folder contents are unavailable."
                : "Reading stored metadata, never your file contents."
              : contentMode
                ? "No matching synthetic content. Enter terms to search the loaded demo."
                : "No matching files in the current retrieval. Select a folder and scan it, or load the synthetic demo."}
          </p>
          <button className="text-button" onClick={focusSearch}>
            Start with a filename <span>↗</span>
          </button>
        </div>
      )}
    </section>
  );
}
export function Details({
  file,
  close,
  copy,
}: {
  file: FileRecord;
  close: () => void;
  copy: () => void;
}) {
  return (
    <aside className="details" aria-label="File details">
      <div className="section-row">
        <span className="eyebrow">FILE DETAILS</span>
        <button
          className="icon-button"
          aria-label="Close details"
          onClick={close}
        >
          <X size={16} />
        </button>
      </div>
      <div className="detail-file">
        <FileIcon extension={file.extension} />
        <h2>{file.filename}</h2>
        <span className="pill">
          {file.synthetic ? "Synthetic sample" : "Stored metadata"}
        </span>
      </div>
      <dl>
        {[
          ["Category", fileCategory(file.extension)],
          ["Extension", file.extension || "None"],
          ["Size", bytes(file.size)],
          ["Created", date(file.createdMs)],
          ["Modified", date(file.modifiedMs)],
          ["Authorized root", file.rootDisplayPath],
          ["Match", file.reason],
          ["Freshness", "Last observed"],
        ].map(([key, value]) => (
          <div key={key}>
            <dt>{key}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>
      <div className="path-box">
        <span className="eyebrow">DISPLAY PATH</span>
        <p>{file.displayPath}</p>
        <button className="text-button" onClick={copy}>
          <Copy size={13} /> Copy display path
        </button>
      </div>
      <p className="muted tiny">
        {observed(file.observedMs)}. This does not verify that the file
        currently exists.
      </p>
      <p className="muted tiny">
        Opening or changing original files is unavailable in this prototype.
      </p>
    </aside>
  );
}
