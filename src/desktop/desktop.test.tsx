// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import { api } from "./api";
import { defaults, loadPreferences, savePreferences } from "./preferences";
import { useSearch } from "./useSearch";
import { Results } from "../components/Results";
import { ScanProgress } from "../components/ScanProgress";
import type {
  FileRecord,
  Filters,
  Page,
  SearchInput,
  SearchMode,
  Snapshot,
} from "./types";
vi.mock("./api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./api")>();
  return {
    ...actual,
    api: {
      initialize: vi.fn(),
      status: vi.fn(),
      search: vi.fn(),
      cancelSearch: vi.fn(),
      cancelScan: vi.fn(),
      selectFolder: vi.fn(),
      setEnabled: vi.fn(),
      removeRoot: vi.fn(),
      reset: vi.fn(),
      loadDemo: vi.fn(),
      unloadDemo: vi.fn(),
      metadata: vi.fn(),
    },
  };
});
const snapshot: Snapshot = {
  ready: true,
  generation: 1,
  storage: "Session-only memory",
  roots: [],
  records: 0,
  scan: {
    state: "idle",
    rootId: null,
    discovered: 0,
    committed: 0,
    skipped: 0,
    errors: 0,
    directories: 0,
    elapsedMs: 0,
  },
  demoLoaded: false,
  error: null,
};
const file: FileRecord = {
  id: "1",
  filename: "Project notes.md",
  displayPath: "Documents/Project notes.md",
  parent: "Documents",
  extension: "md",
  size: 40,
  createdMs: null,
  modifiedMs: 1700000000000,
  observedMs: 1700000000000,
  rootId: 1,
  rootDisplayPath: "Synthetic demonstration",
  reason: "filename prefix",
  freshness: "LastObserved",
  synthetic: true,
  content: null,
};
const filters: Filters = {
  category: "all",
  extension: "",
  size: "any",
  modified: "",
  rootId: null,
  sort: "relevance",
};
function page(input: SearchInput, patch: Partial<Page> = {}): Page {
  return {
    requestId: input.requestId,
    generation: input.generation,
    mode: input.mode ?? "filename",
    results: [],
    state: "complete",
    limits: [],
    candidates: 0,
    hasMore: false,
    backendMs: 1,
    ...patch,
  };
}
async function tick(ms = 200) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}
async function mount() {
  render(<App />);
  await tick(0);
}
beforeEach(() => {
  vi.useFakeTimers();
  vi.resetAllMocks();
  localStorage.clear();
  vi.stubGlobal(
    "matchMedia",
    vi.fn(() => ({
      matches: false,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    })),
  );
  HTMLDialogElement.prototype.showModal = function () {
    this.setAttribute("open", "");
  };
  vi.mocked(api.initialize).mockResolvedValue(snapshot);
  vi.mocked(api.status).mockResolvedValue(snapshot);
  vi.mocked(api.search).mockImplementation(async (input) => page(input));
  vi.mocked(api.cancelSearch).mockResolvedValue();
  vi.mocked(api.cancelScan).mockResolvedValue();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});
describe("desktop prototype IPC boundary", () => {
  it("initializes explicitly and debounces typed search without sending UI-only fields", async () => {
    await mount();
    await tick(200);
    vi.mocked(api.search).mockClear();
    fireEvent.change(screen.getByRole("textbox", { name: "Search files" }), {
      target: { value: "project" },
    });
    await tick(199);
    expect(api.search).not.toHaveBeenCalled();
    await tick(1);
    expect(api.search).toHaveBeenCalledWith(
      expect.objectContaining({ text: "project", generation: 1, limit: 25 }),
    );
    expect(api.search).toHaveBeenCalledTimes(1);
    expect(api.search).toHaveBeenLastCalledWith(
      expect.not.objectContaining({ debounce: expect.anything() }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(
      (
        screen.getByRole("textbox", {
          name: "Search files",
        }) as HTMLInputElement
      ).value,
    ).toBe("");
  });
  it("cancels superseded work and ignores out-of-order replies", async () => {
    let oldResolve!: (page: Page) => void;
    vi.mocked(api.search)
      .mockImplementationOnce(
        (input) =>
          new Promise((resolve) => {
            oldResolve = (reply) =>
              resolve({ ...reply, requestId: input.requestId });
          }),
      )
      .mockImplementation(async (input) =>
        page(input, { results: [{ ...file, filename: "new.txt" }] }),
      );
    const hook = renderHook(
      ({ text }) => useSearch(text, filters, 0, defaults, "filename", 1, false),
      { initialProps: { text: "old" } },
    );
    await tick();
    const oldInput = vi.mocked(api.search).mock.calls[0][0];
    hook.rerender({ text: "new" });
    await tick();
    expect(api.cancelSearch).toHaveBeenCalledWith(oldInput.requestId);
    expect(hook.result.current.page?.results[0].filename).toBe("new.txt");
    await act(async () =>
      oldResolve(
        page(oldInput, { results: [{ ...file, filename: "old.txt" }] }),
      ),
    );
    expect(hook.result.current.page?.results[0].filename).toBe("new.txt");
  });
  it("cancels and rejects replies from a superseded search mode", async () => {
    let filenameResolve!: (reply: Page) => void;
    vi.mocked(api.search)
      .mockImplementationOnce(
        (input) =>
          new Promise((resolve) => {
            filenameResolve = (reply) =>
              resolve({ ...reply, requestId: input.requestId });
          }),
      )
      .mockImplementation(async (input) =>
        page(input, {
          mode: "content",
          results: [{ ...file, filename: "demo.txt" }],
        }),
      );
    const hook = renderHook(
      ({ mode }) =>
        useSearch("synthetic", filters, 0, defaults, mode, 1, false),
      { initialProps: { mode: "filename" as SearchMode } },
    );
    await tick();
    const oldInput = vi.mocked(api.search).mock.calls[0][0];
    hook.rerender({ mode: "content" });
    await tick();
    expect(api.cancelSearch).toHaveBeenCalledWith(oldInput.requestId);
    expect(vi.mocked(api.search).mock.calls[1][0].mode).toBe("content");
    await act(async () =>
      filenameResolve(
        page(oldInput, { results: [{ ...file, filename: "old.txt" }] }),
      ),
    );
    expect(hook.result.current.page?.results[0].filename).toBe("demo.txt");
  });
  it("does not submit an empty content query", async () => {
    const hook = renderHook(() =>
      useSearch("", filters, 0, defaults, "content", 1, false),
    );
    await tick();
    expect(api.search).not.toHaveBeenCalled();
    expect(hook.result.current.error).toBeNull();
  });
  it("invalidates a displayed page immediately when authorization generation changes", async () => {
    vi.mocked(api.search).mockImplementation(async (input) =>
      page(input, { results: [file] }),
    );
    const hook = renderHook(
      ({ generation }) =>
        useSearch(
          "project",
          filters,
          0,
          defaults,
          "filename",
          generation,
          false,
        ),
      { initialProps: { generation: 1 } },
    );
    await tick();
    expect(hook.result.current.page?.results).toHaveLength(1);
    hook.rerender({ generation: 2 });
    expect(hook.result.current.page).toBeNull();
    expect(api.cancelSearch).toHaveBeenCalled();
  });
  it("blocks search during database-exclusive work and cancels current requests", async () => {
    const hook = renderHook(
      ({ blocked }) =>
        useSearch("project", filters, 0, defaults, "filename", 1, blocked),
      { initialProps: { blocked: false } },
    );
    await tick();
    hook.rerender({ blocked: true });
    await tick(500);
    expect(hook.result.current.page).toBeNull();
    expect(api.search).toHaveBeenCalledTimes(1);
    expect(api.cancelSearch).toHaveBeenCalled();
  });
  it("maps category, extension, size, dates, roots and sorting into bounded requests", async () => {
    await mount();
    fireEvent.click(screen.getByRole("button", { name: "Images" }));
    await tick();
    expect(api.search).toHaveBeenLastCalledWith(
      expect.objectContaining({ category: "images", offset: 0 }),
    );
    fireEvent.change(screen.getByLabelText("Extension filter"), {
      target: { value: "pdf" },
    });
    fireEvent.change(screen.getByLabelText("File size filter"), {
      target: { value: "small" },
    });
    fireEvent.change(screen.getByLabelText("Modification date filter"), {
      target: { value: "2026-12-04" },
    });
    fireEvent.change(screen.getByLabelText("Sort results"), {
      target: { value: "size" },
    });
    await tick();
    expect(api.search).toHaveBeenLastCalledWith(
      expect.objectContaining({
        category: "all",
        extension: "pdf",
        size: "small",
        modified: "2026-12-04",
        sort: "size",
      }),
    );
    expect(
      (screen.getByRole("button", { name: "Other" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);
  });
  it("pages using offsets without claiming an exhaustive match total", async () => {
    vi.mocked(api.search).mockImplementation(async (input) =>
      page(input, {
        results: [{ ...file, id: String(input.offset + 1) }],
        hasMore: input.offset === 0,
        candidates: 40,
      }),
    );
    await mount();
    await tick();
    fireEvent.click(screen.getByLabelText("Next page"));
    await tick();
    expect(api.search).toHaveBeenLastCalledWith(
      expect.objectContaining({ offset: 25, limit: 25 }),
    );
    expect(
      (screen.getByLabelText("Next page") as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(screen.queryByText("40 matching files")).toBeNull();
  });
  it("renders empty results and safe query errors", async () => {
    await mount();
    await tick();
    expect(screen.getByText("A place for everything.")).toBeTruthy();
    vi.mocked(api.search).mockRejectedValue({
      code: "invalid_query",
      message: "unterminated quote",
    });
    fireEvent.change(screen.getByLabelText("Search files"), {
      target: { value: '"oops' },
    });
    await tick();
    expect(screen.getByRole("alert").textContent).toContain(
      "unterminated quote",
    );
  });
  it("shows database initialization failure without fabricating results", async () => {
    vi.mocked(api.initialize).mockRejectedValue({
      code: "database_unavailable",
      message: "Initialization failed",
    });
    await mount();
    expect(screen.getByRole("alert").textContent).toContain(
      "Initialization failed",
    );
    expect(api.search).not.toHaveBeenCalled();
  });
  it("allows confirmed reset after database initialization failure", async () => {
    vi.mocked(api.initialize).mockRejectedValue({
      code: "database_unavailable",
      message: "Initialization failed",
    });
    vi.mocked(api.reset).mockResolvedValue({ ...snapshot, generation: 2 });
    await mount();
    fireEvent.click(screen.getByRole("button", { name: "Index" }));
    const reset = screen.getByRole("button", { name: "Reset index" });
    expect((reset as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(reset);
    expect(api.reset).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Confirm removal" }));
    await tick(0);
    expect(api.reset).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("alert")).toBeNull();
  });
  it("requires confirmation before metadata removal", async () => {
    const registered = {
      ...snapshot,
      roots: [
        {
          id: 1,
          displayPath: "Synthetic demonstration",
          enabled: true,
          synthetic: true,
          lastScan: null,
        },
      ],
    };
    vi.mocked(api.initialize).mockResolvedValue(registered);
    vi.mocked(api.removeRoot).mockResolvedValue({ ...snapshot, generation: 2 });
    await mount();
    fireEvent.click(screen.getByRole("button", { name: "Folders" }));
    fireEvent.click(
      screen.getByLabelText("Remove folder Synthetic demonstration"),
    );
    expect(api.removeRoot).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog").textContent).toContain(
      "Original files will not be deleted",
    );
    fireEvent.click(screen.getByRole("button", { name: "Confirm removal" }));
    await tick(0);
    expect(api.removeRoot).toHaveBeenCalledWith(1);
  });
  it("supports Ctrl+K focus and preference-driven theme changes", async () => {
    await mount();
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    fireEvent.click(screen.getByRole("button", { name: "Dark" }));
    expect(document.documentElement.dataset.theme).toBe("dark");
    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    await tick(0);
    expect(document.activeElement).toBe(
      screen.getByRole("textbox", { name: "Search files" }),
    );
    expect(localStorage.getItem("recalldesk-ui-v1")).not.toContain(
      "Project notes",
    );
  });
});
describe("result and progress contracts", () => {
  it("discloses limited heuristic retrieval and historical freshness", () => {
    render(
      <Results
        page={page({ requestId: 1, generation: 1 } as SearchInput, {
          results: [file],
          state: "limited",
          limits: ["FuzzyHeuristic"],
        })}
        pending={false}
        selected={null}
        select={vi.fn()}
        details={false}
        offset={0}
        limit={25}
        paginate={vi.fn()}
        focusSearch={vi.fn()}
      />,
    );
    expect(screen.getByText(/Additional matching files/).textContent).toContain(
      "not exhaustive",
    );
    expect(screen.getByText(/Last observed/)).toBeTruthy();
  });
  it("uses keyboard selection and Enter for metadata, never file execution", () => {
    const select = vi.fn();
    render(
      <Results
        page={page({ requestId: 1, generation: 1 } as SearchInput, {
          results: [file],
        })}
        pending={false}
        selected={null}
        select={select}
        details={false}
        offset={0}
        limit={25}
        paginate={vi.fn()}
        focusSearch={vi.fn()}
      />,
    );
    fireEvent.keyDown(screen.getByRole("listbox"), { key: "ArrowDown" });
    expect(select).toHaveBeenLastCalledWith(file, false);
    fireEvent.keyDown(screen.getByRole("listbox"), { key: "Enter" });
    expect(select).toHaveBeenLastCalledWith(file, true);
  });
  it("renders filenames as text without injecting HTML", () => {
    const malicious = { ...file, filename: '<img src=x onerror="alert(1)">' };
    render(
      <Results
        page={page({ requestId: 1, generation: 1 } as SearchInput, {
          results: [malicious],
        })}
        pending={false}
        selected={null}
        select={vi.fn()}
        details={false}
        offset={0}
        limit={25}
        paginate={vi.fn()}
        focusSearch={vi.fn()}
      />,
    );
    expect(screen.getByText(malicious.filename)).toBeTruthy();
    expect(document.querySelector("img")).toBeNull();
  });
  it("renders Unicode highlights, partial warnings and snippets as text", () => {
    const unsafe = '<img src=x onerror="alert(1)"> Café';
    const partial = {
      ...file,
      content: {
        state: "partial" as const,
        warningSummary: "Some generated segments were omitted.",
        citations: [
          {
            snippet: unsafe,
            highlights: [
              { startChar: unsafe.indexOf("Café"), endChar: unsafe.length },
            ],
            location: {
              location: { Line: { number: 1 } },
              summary: "Line 1",
            },
          },
        ],
      },
    };
    render(
      <Results
        page={page({ requestId: 1, generation: 1 } as SearchInput, {
          mode: "content",
          results: [partial],
        })}
        pending={false}
        selected={null}
        select={vi.fn()}
        details={false}
        offset={0}
        limit={25}
        paginate={vi.fn()}
        focusSearch={vi.fn()}
      />,
    );
    expect(screen.getByText("Café").tagName).toBe("MARK");
    expect(
      screen.getByText("Some generated segments were omitted."),
    ).toBeTruthy();
    expect(document.querySelector("img")).toBeNull();
  });
  it("shows real scan counters and indeterminate progress with cancellation", () => {
    const cancel = vi.fn();
    render(
      <ScanProgress
        scan={{
          ...snapshot.scan,
          state: "running",
          discovered: 123,
          committed: 100,
          skipped: 2,
        }}
        cancel={cancel}
      />,
    );
    expect(screen.getByRole("progressbar").hasAttribute("value")).toBe(false);
    expect(screen.getByText("123")).toBeTruthy();
    expect(screen.getByText("100")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Cancel scan" }));
    expect(cancel).toHaveBeenCalledOnce();
  });
  it("discloses cancelled retrieval", () => {
    render(
      <Results
        page={page({ requestId: 1, generation: 1 } as SearchInput, {
          state: "cancelled",
        })}
        pending={false}
        selected={null}
        select={vi.fn()}
        details={false}
        offset={0}
        limit={25}
        paginate={vi.fn()}
        focusSearch={vi.fn()}
      />,
    );
    expect(screen.getByText(/Search cancelled/)).toBeTruthy();
  });
  it("bounds persisted preferences and drops unknown potentially sensitive fields", () => {
    localStorage.setItem(
      "recalldesk-ui-v1",
      JSON.stringify({
        theme: "unknown",
        debounce: 0,
        limit: 100000,
        sort: "sql",
        fuzzy: true,
        history: "private",
      }),
    );
    const p = loadPreferences();
    expect(p).toEqual({ ...defaults, fuzzy: true });
    savePreferences(p);
    expect(localStorage.getItem("recalldesk-ui-v1")).not.toContain("private");
  });
});
