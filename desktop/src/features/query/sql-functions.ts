export type SqlFunction = {
  name: string;
  type: string;
  hint: string;
  examples: string[];
  columns?: { name: string; type: string }[];
};

export const SQL_FUNCTIONS: SqlFunction[] = [
  {
    name: "search",
    type: "rows",
    hint: "Pages with all these words. Use after FROM",
    examples: ["search('privacy')", "search('\"privacy notice\" cookies')"],
    columns: [
      { name: "url", type: "text" },
      { name: "host", type: "text" },
      { name: "site", type: "text" },
      { name: "title", type: "text" },
      { name: "format", type: "text" },
      { name: "capture_id", type: "text" },
      { name: "observed_at", type: "timestamp" },
      { name: "score", type: "float" },
      { name: "snippet", type: "text" },
    ],
  },
  {
    name: "css",
    type: "boolean",
    hint: "Nodes that match a CSS selector",
    examples: ["css('article h2')", "css(d.node_index, 'article h2')"],
  },
  {
    name: "site_of",
    type: "text",
    hint: "The site a host belongs to",
    examples: ["site_of(target_host)"],
  },
];
