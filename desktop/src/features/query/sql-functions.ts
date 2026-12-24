export type SqlFunction = {
  name: string;
  type: string;
  hint: string;
  examples: string[];
};

export const SQL_FUNCTIONS: SqlFunction[] = [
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
