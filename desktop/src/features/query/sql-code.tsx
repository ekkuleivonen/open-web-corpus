import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { PostgreSQL, sql, SQLDialect, type SQLNamespace } from "@codemirror/lang-sql";
import { bracketMatching, indentOnInput } from "@codemirror/language";
import { keymap } from "@codemirror/view";
import { highlightTree, tagHighlighter, tags } from "@lezer/highlight";
import { cn } from "cn";
import { Fragment, useMemo } from "react";
import { SQL_FUNCTIONS } from "@/features/query/sql-functions";
import { sqlPieces } from "@/features/query/sql-pieces";
import { sqlHighlighting } from "@/features/query/sql-theme";
import type { TableInfo, ViewInfo } from "@/lib/control";

const NO_VIEWS: ViewInfo[] = [];

const COLUMN_WORDS = new Set(["attributes", "depth", "name", "namespace", "path", "query", "search", "text", "value"]);

function withoutColumns(words = ""): string {
  return words
    .split(" ")
    .filter((word) => !COLUMN_WORDS.has(word))
    .join(" ");
}

const corpusDialect = SQLDialect.define({
  ...PostgreSQL.spec,
  keywords: withoutColumns(PostgreSQL.spec.keywords),
  types: withoutColumns(PostgreSQL.spec.types),
});

const sqlTagHighlighter = tagHighlighter([
  { tag: [tags.keyword, tags.operatorKeyword, tags.modifier], class: "sql-tok-keyword" },
  { tag: [tags.string, tags.special(tags.string)], class: "sql-tok-string" },
  { tag: [tags.number, tags.bool, tags.null], class: "sql-tok-number" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], class: "sql-tok-comment" },
  { tag: [tags.typeName, tags.standard(tags.name)], class: "sql-tok-type" },
  { tag: [tags.operator, tags.punctuation, tags.bracket, tags.separator], class: "sql-tok-operator" },
  { tag: [tags.name, tags.propertyName, tags.special(tags.name)], class: "sql-tok-name" },
]);

export type SqlTokenSegment = {
  text: string;
  className?: string;
};

export function highlightSqlSegments(source: string): SqlTokenSegment[] {
  if (!source) return [];
  const tree = corpusDialect.language.parser.parse(source);
  const pieces = sqlPieces(tree, (from, to) => source.slice(from, to));
  const segments: SqlTokenSegment[] = [];
  let cursor = 0;

  highlightTree(tree, sqlTagHighlighter, (from, to, classes) => {
    if (from > cursor) {
      segments.push({ text: source.slice(cursor, from) });
    }
    if (to > from) {
      while (pieces.length > 0 && pieces[0].to <= from) pieces.shift();
      const piece = pieces.length > 0 && pieces[0].from <= from ? pieces[0] : null;
      segments.push({ text: source.slice(from, to), className: piece ? `sql-${piece.kind}` : classes });
    }
    cursor = to;
  });

  if (cursor < source.length) {
    segments.push({ text: source.slice(cursor) });
  }
  return segments;
}

export function SqlCode({ sql: source, className }: { sql: string; className?: string }) {
  const segments = useMemo(() => highlightSqlSegments(source), [source]);

  return (
    <pre className={cn("overflow-x-auto font-mono text-xs leading-relaxed text-foreground select-text", className)}>
      <code>
        {segments.map((segment, index) =>
          segment.className ? (
            <span key={index} className={segment.className}>
              {segment.text}
            </span>
          ) : (
            <Fragment key={index}>{segment.text}</Fragment>
          ),
        )}
      </code>
    </pre>
  );
}

export function buildSqlSchema(tables: TableInfo[], views: ViewInfo[] = NO_VIEWS): SQLNamespace {
  const schema: Record<string, SQLNamespace> = Object.fromEntries(
    tables.map((table) => [table.name, table.columns.map((column) => column.name)]),
  );
  const activeViews = views.filter((view) => !view.error);
  if (activeViews.length > 0) {
    schema.views = Object.fromEntries(
      activeViews.map((view) => [view.name, view.columns.map((column) => column.name)]),
    );
  }
  return schema;
}

export function createSqlExtensions(tables: TableInfo[], views: ViewInfo[] = NO_VIEWS) {
  const schema = buildSqlSchema(tables, views);
  return [
    sql({ dialect: corpusDialect, schema, upperCaseKeywords: true }),
    sqlHighlighting,
    indentOnInput(),
    bracketMatching(),
    closeBrackets(),
    autocompletion({
      icons: false,
      override: undefined,
    }),
    corpusDialect.language.data.of({
      autocomplete: [
        ...SQL_FUNCTIONS.map((item) => ({
          label: item.name,
          type: "function",
          detail: item.hint,
          apply: `${item.name}(`,
        })),
        { label: "css", type: "function", detail: "node matches a CSS selector", apply: "css(" },
      ],
    }),
    keymap.of([...closeBracketsKeymap, ...completionKeymap]),
  ];
}
