import { useCallback, useEffect, useRef, useState } from "react";
import { api, userError } from "./api";
import type { AppError, Snapshot } from "./types";
export function useDesktop() {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [error, setError] = useState<AppError | null>(null);
  const [busy, setBusy] = useState(false);
  const mounted = useRef(false);
  const revision = useRef(0);
  const apply = useCallback((next: Snapshot) => {
    if (next.error) setError(next.error);
    setSnapshot((old) =>
      old && old.generation > next.generation ? old : next,
    );
  }, []);
  useEffect(() => {
    mounted.current = true;
    let disposed = false;
    let inFlight = false;
    void api
      .initialize()
      .then((s) => {
        if (!disposed) apply(s);
      })
      .catch((e) => {
        if (!disposed) setError(userError(e));
      });
    const timer = setInterval(() => {
      if (inFlight) return;
      inFlight = true;
      void api
        .status()
        .then((s) => {
          if (!disposed) apply(s);
        })
        .catch((e) => {
          if (!disposed) setError(userError(e));
        })
        .finally(() => {
          inFlight = false;
        });
    }, 500);
    return () => {
      disposed = true;
      mounted.current = false;
      clearInterval(timer);
    };
  }, [apply]);
  const action = useCallback(
    async (run: () => Promise<Snapshot>) => {
      const current = ++revision.current;
      setBusy(true);
      setError(null);
      try {
        const result = await run();
        if (mounted.current && current === revision.current) apply(result);
      } catch (e) {
        if (mounted.current && current === revision.current)
          setError(userError(e));
      } finally {
        if (mounted.current && current === revision.current) setBusy(false);
      }
    },
    [apply],
  );
  return { snapshot, error, busy, action, dismissError: () => setError(null) };
}
