import { LoaderCircle, Square } from "lucide-react";
import type { Scan } from "../desktop/types";
export function ScanProgress({
  scan,
  cancel,
}: {
  scan: Scan;
  cancel: () => void;
}) {
  if (scan.state === "idle") return null;
  return (
    <section className="scan-progress" aria-label="Scan progress">
      <div className="section-row">
        <strong>
          {scan.state === "running" ? (
            <>
              <LoaderCircle className="spin" size={16} /> Discovering files
            </>
          ) : (
            `Scan ${scan.state}`
          )}
        </strong>
        {scan.state === "running" && (
          <button onClick={cancel} className="button small">
            <Square size={12} /> Cancel scan
          </button>
        )}
      </div>
      {scan.state === "running" && (
        <progress aria-label="Discovery in progress" />
      )}
      <div className="scan-counters">
        <span>
          <b>{scan.discovered.toLocaleString()}</b> discovered
        </span>
        <span>
          <b>{scan.committed.toLocaleString()}</b> committed
        </span>
        <span>
          <b>{scan.skipped.toLocaleString()}</b> skipped
        </span>
        <span>
          <b>{scan.errors.toLocaleString()}</b> errors
        </span>
        <span>{(scan.elapsedMs / 1000).toFixed(1)} s</span>
      </div>
      <p className="muted tiny">
        {scan.state === "running"
          ? "Search is paused while the single database worker scans."
          : "Counts describe this scan. Missing-file reconciliation is disabled."}
      </p>
    </section>
  );
}
