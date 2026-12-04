import { invoke } from "@tauri-apps/api/core";
import type {
  AppError,
  FileRecord,
  Page,
  SearchInput,
  Snapshot,
} from "./types";
type Reply =
  | { kind: "status"; data: Snapshot }
  | { kind: "page"; data: Page }
  | { kind: "metadata"; data: FileRecord };
function unwrap(reply: Reply, kind: "status"): Snapshot;
function unwrap(reply: Reply, kind: "page"): Page;
function unwrap(reply: Reply, kind: "metadata"): FileRecord;
function unwrap(
  reply: Reply,
  kind: Reply["kind"],
): Snapshot | Page | FileRecord {
  if (reply.kind !== kind)
    throw {
      code: "invalid_response",
      message: "The desktop returned an unexpected response.",
    };
  return reply.data;
}
async function statusCommand(command: string, args?: Record<string, unknown>) {
  return unwrap(await invoke<Reply>(command, args), "status");
}
export const api = {
  status: () => invoke<Snapshot>("app_status"),
  initialize: () => statusCommand("initialize_prototype"),
  selectFolder: () => statusCommand("select_folder"),
  setEnabled: (id: number, enabled: boolean) =>
    statusCommand("set_root_enabled", { id, enabled }),
  removeRoot: (id: number) =>
    statusCommand("remove_root", { id, confirmed: true }),
  scan: (id: number) => statusCommand("start_scan", { id }),
  cancelScan: () => invoke<void>("cancel_scan"),
  search: async (input: SearchInput) =>
    unwrap(await invoke<Reply>("execute_search", { input }), "page"),
  cancelSearch: (requestId: number) =>
    invoke<void>("cancel_search", { requestId }),
  metadata: async (id: string, generation: number) =>
    unwrap(
      await invoke<Reply>("get_file_metadata", { id, generation }),
      "metadata",
    ),
  reset: () => statusCommand("reset_index", { confirmed: true }),
  loadDemo: () => statusCommand("load_demo"),
  unloadDemo: () => statusCommand("unload_demo"),
};
export function userError(error: unknown): AppError {
  if (
    typeof error === "object" &&
    error !== null &&
    "code" in error &&
    "message" in error &&
    typeof error.code === "string" &&
    typeof error.message === "string"
  )
    return { code: error.code, message: error.message };
  return {
    code: "desktop_unavailable",
    message:
      "The desktop connection is unavailable. Launch RecallDesk with npm run tauri dev.",
  };
}
