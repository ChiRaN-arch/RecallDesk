export interface AppError {
  code: string;
  message: string;
}
export interface Scan {
  state: string;
  rootId: number | null;
  discovered: number;
  committed: number;
  skipped: number;
  errors: number;
  directories: number;
  elapsedMs: number;
}
export interface Root {
  id: number;
  displayPath: string;
  enabled: boolean;
  synthetic: boolean;
  lastScan: Scan | null;
}
export interface Snapshot {
  ready: boolean;
  generation: number;
  storage: string;
  roots: Root[];
  records: number;
  scan: Scan;
  demoLoaded: boolean;
  error: AppError | null;
}
export interface FileRecord {
  id: string;
  filename: string;
  displayPath: string;
  parent: string;
  extension: string | null;
  size: number;
  createdMs: number | null;
  modifiedMs: number | null;
  observedMs: number | null;
  rootId: number;
  rootDisplayPath: string;
  reason: string;
  freshness: "LastObserved";
  synthetic: boolean;
}
export interface SearchInput {
  requestId: number;
  generation: number;
  text: string;
  category: string;
  extension: string;
  size: string;
  modified: string;
  rootId: number | null;
  sort: string;
  limit: number;
  offset: number;
  fuzzy: boolean;
  utcOffsetSeconds: number;
}
export interface Page {
  requestId: number;
  generation: number;
  results: FileRecord[];
  state: "complete" | "limited" | "cancelled";
  limits: string[];
  candidates: number;
  hasMore: boolean;
  backendMs: number;
}
export interface Filters {
  category: string;
  extension: string;
  size: string;
  modified: string;
  rootId: number | null;
  sort: string;
}
export interface Preferences {
  theme: "dark" | "light" | "system";
  debounce: number;
  limit: number;
  sort: string;
  fuzzy: boolean;
}
export type Screen = "Search" | "Folders" | "Index" | "Settings";
