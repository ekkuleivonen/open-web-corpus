import { quote } from "@/lib/sql";

export function previewQuery(table: string) {
  return `SELECT *\nFROM ${table}\nLIMIT 100`;
}

export function buildStarterQueries(site?: string | null) {
  const targetSite = site || "example.com";
  return [
    {
      title: "Hosts by page count",
      detail: "Indexed pages and last observation per host",
      sql: "SELECT site, host, pages, captures, last_observed_at\nFROM hosts\nORDER BY pages DESC\nLIMIT 20",
    },
    {
      title: "Search by words",
      detail: "Best matches first, with the text around them",
      sql: "SELECT url, title, score, snippet\nFROM search('privacy')\nORDER BY score DESC\nLIMIT 20",
    },
    {
      title: "Latest captures",
      detail: "Newest captures and their flags",
      sql: "SELECT url, http_status, observed_at, flags\nFROM captures\nORDER BY observed_at DESC\nLIMIT 50",
    },
    {
      title: `Headings on ${targetSite}`,
      detail: "Every h2 on the latest version of each page",
      sql: `SELECT p.url, d.text\nFROM dom d\nJOIN pages p USING (capture_id)\nWHERE p.site = ${quote(targetSite)} AND d.name = 'h2'\nLIMIT 100`,
    },
    {
      title: "Flagged captures",
      detail: "Blocked, sign-in walled or failed attempts",
      sql: "SELECT url, http_status, flags, observed_at\nFROM captures\nWHERE flagged\nORDER BY observed_at DESC\nLIMIT 50",
    },
  ];
}

export const starterQueries = buildStarterQueries();
