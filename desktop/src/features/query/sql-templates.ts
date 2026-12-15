export function previewQuery(table: string) {
  return `SELECT *\nFROM ${table}\nLIMIT 100`;
}

export const starterQueries = [
  {
    title: "Hosts by page count",
    detail: "Which hosts have indexed pages, and how fresh they are",
    sql: "SELECT site, host, pages, captures, last_observed_at\nFROM hosts\nORDER BY pages DESC\nLIMIT 20",
  },
  {
    title: "Latest captures",
    detail: "The newest fetches, and whether each was flagged",
    sql: "SELECT url, observed_at, flags\nFROM captures\nORDER BY observed_at DESC\nLIMIT 50",
  },
  {
    title: "Headings on one site",
    detail: "Every h2 in the latest version of each page",
    sql: "SELECT p.url, d.text\nFROM dom d\nJOIN pages p USING (capture_id)\nWHERE p.site = 'example.com' AND d.name = 'h2'\nLIMIT 100",
  },
];
