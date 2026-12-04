export function bytes(value: number) {
  if (value < 1000) return `${value} B`;
  if (value < 1_000_000) return `${(value / 1000).toFixed(1)} KB`;
  if (value < 1_000_000_000) return `${(value / 1_000_000).toFixed(1)} MB`;
  return `${(value / 1_000_000_000).toFixed(1)} GB`;
}
export function fileCategory(extension: string | null) {
  const ext = extension?.toLowerCase() || "";
  for (const [label, extensions] of [
    ["Documents", ["pdf", "doc", "docx", "txt", "md", "odt", "rtf"]],
    ["Images", ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp"]],
    ["Audio", ["mp3", "wav", "flac", "ogg", "m4a", "aac"]],
    ["Video", ["mp4", "mkv", "mov", "avi", "webm"]],
    ["Code", ["rs", "ts", "tsx", "js", "jsx", "py", "c", "cpp", "h", "java"]],
    ["Archives", ["zip", "7z", "tar", "gz", "rar", "xz"]],
  ] as const) {
    if ((extensions as readonly string[]).includes(ext)) return label;
  }
  return "Other";
}
export function date(value: number | null) {
  return value === null || !Number.isFinite(new Date(value).getTime())
    ? "Unavailable"
    : new Date(value).toLocaleDateString(undefined, {
        year: "numeric",
        month: "short",
        day: "numeric",
      });
}
export function observed(value: number | null) {
  return value === null
    ? "Observation time unavailable"
    : `Observed during scan starting ${new Date(value).toLocaleString()}`;
}
