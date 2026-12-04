import type { Preferences } from "./types";
const key = "recalldesk-ui-v1";
export const defaults: Preferences = {
  theme: "system",
  debounce: 200,
  limit: 25,
  sort: "relevance",
  fuzzy: false,
};
export function loadPreferences(): Preferences {
  try {
    const p = JSON.parse(
      localStorage.getItem(key) || "null",
    ) as Partial<Preferences> | null;
    if (!p) return defaults;
    return {
      theme: ["dark", "light", "system"].includes(p.theme || "")
        ? p.theme!
        : defaults.theme,
      debounce:
        typeof p.debounce === "number" &&
        Number.isInteger(p.debounce) &&
        p.debounce >= 100 &&
        p.debounce <= 1000
          ? p.debounce
          : defaults.debounce,
      limit: [10, 25, 50, 100].includes(p.limit || 0)
        ? p.limit!
        : defaults.limit,
      sort: ["relevance", "name", "size", "modified"].includes(p.sort || "")
        ? p.sort!
        : defaults.sort,
      fuzzy: typeof p.fuzzy === "boolean" ? p.fuzzy : false,
    };
  } catch {
    return defaults;
  }
}
export function savePreferences(p: Preferences) {
  try {
    localStorage.setItem(
      key,
      JSON.stringify({
        theme: p.theme,
        debounce: p.debounce,
        limit: p.limit,
        sort: p.sort,
        fuzzy: p.fuzzy,
      }),
    );
  } catch {
    /* Preferences can remain session-only when storage is unavailable. */
  }
}
