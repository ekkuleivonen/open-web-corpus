const quote = (text: string) => `'${text.replaceAll("'", "''")}'`;

export function siteQuery(site: string) {
  return `SELECT url, observed_at\nFROM pages\nWHERE site = ${quote(site)}\nORDER BY observed_at DESC\nLIMIT 100`;
}

export function previewQuery(table: string) {
  return `SELECT *\nFROM ${table}\nLIMIT 100`;
}

export const starterQueries = [
  {
    title: "Hosts by page count",
    detail: "What the network holds, and how fresh it is",
    sql: "SELECT site, host, pages, captures, last_observed_at\nFROM hosts\nORDER BY pages DESC\nLIMIT 20",
  },
  {
    title: "Latest captures",
    detail: "The newest fetches, and whether each was complete",
    sql: "SELECT url, observed_at, is_complete\nFROM captures\nORDER BY observed_at DESC\nLIMIT 50",
  },
  {
    title: "Headings on one site",
    detail: "Every h2 in the latest version of each page",
    sql: "SELECT p.url, d.text\nFROM dom d\nJOIN pages p USING (capture_id)\nWHERE p.site = 'example.com' AND d.name = 'h2'\nLIMIT 100",
  },
  {
    title: "Removals",
    detail: "What admins took out of the corpus, and why",
    sql: "SELECT target, target_kind, removed_by, removed_at\nFROM removals\nORDER BY removed_at DESC",
  },
];
