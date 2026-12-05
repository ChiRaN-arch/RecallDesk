import { useEffect, useRef, useState } from "react";
import { api, userError } from "./api";
import type { AppError, Filters, Page, Preferences, SearchMode } from "./types";
let sequence = Date.now() * 1000;
export function useSearch(
  text: string,
  filters: Filters,
  offset: number,
  preferences: Preferences,
  mode: SearchMode,
  generation: number | undefined,
  blocked: boolean,
) {
  const [page, setPage] = useState<Page | null>(null);
  const [error, setError] = useState<AppError | null>(null);
  const [pending, setPending] = useState(false);
  const [elapsed, setElapsed] = useState(0);
  const [pageKey, setPageKey] = useState("");
  const revision = useRef(0);
  const active = useRef<number | null>(null);
  const key = JSON.stringify({
    text,
    mode,
    ...filters,
    offset,
    limit: preferences.limit,
    fuzzy: preferences.fuzzy,
    debounce: preferences.debounce,
  });
  useEffect(() => {
    const version = ++revision.current;
    setPage(null);
    setError(null);
    setPending(false);
    if (
      blocked ||
      generation === undefined ||
      (mode === "content" && text.trim().length === 0)
    )
      return;
    const payload = JSON.parse(key) as Filters & {
      text: string;
      offset: number;
      limit: number;
      fuzzy: boolean;
      debounce: number;
      mode: SearchMode;
    };
    const { debounce, ...request } = payload;
    setPending(true);
    const timer = setTimeout(() => {
      const requestId = ++sequence;
      active.current = requestId;
      const started = performance.now();
      void api
        .search({
          ...request,
          requestId,
          generation,
          utcOffsetSeconds: -new Date().getTimezoneOffset() * 60,
        })
        .then((result) => {
          if (
            version !== revision.current ||
            result.requestId !== requestId ||
            result.generation !== generation
          )
            return;
          setPage(result);
          setPageKey(key);
          setElapsed(performance.now() - started);
        })
        .catch((e) => {
          if (version === revision.current) setError(userError(e));
        })
        .finally(() => {
          if (version === revision.current) setPending(false);
        });
    }, debounce);
    return () => {
      clearTimeout(timer);
      ++revision.current;
      if (active.current !== null) {
        void api.cancelSearch(active.current).catch(() => {});
        active.current = null;
      }
    };
  }, [key, generation, blocked]);
  return {
    page:
      !blocked && pageKey === key && page?.generation === generation
        ? page
        : null,
    error,
    pending,
    elapsed,
  };
}
