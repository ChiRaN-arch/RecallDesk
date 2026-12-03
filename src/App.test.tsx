import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import App from "./App";

describe("welcome screen", () => {
  it("identifies the application and its local-first purpose", () => {
    const html = renderToStaticMarkup(<App />);
    expect(html).toContain("RecallDesk");
    expect(html).toContain("Local-first AI Search");
    expect(html).toContain("0.1.0-dev");
  });
});
