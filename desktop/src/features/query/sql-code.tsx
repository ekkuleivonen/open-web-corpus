import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { PostgreSQL, sql, SQLDialect, type SQLNamespace } from "@codemirror/lang-sql";
import { bracketMatching, indentOnInput } from "@codemirror/language";
import { EditorView, keymap } from "@codemirror/view";
import { highlightTree, tagHighlighter, tags } from "@lezer/highlight";
import { cn } from "cn";
import { Fragment, useMemo } from "react";
import { CodeEditor } from "@/components/code-editor";
import { SQL_FUNCTIONS } from "@/features/query/sql-functions";
import { sqlHighlighting } from "@/features/query/sql-theme";
import type { TableInfo, ViewInfo } from "@/lib/control";

const NO_TABLES: TableInfo[] = [];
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

const compactFieldTheme = EditorView.theme({
  ".cm-content": { padding: "8px 0" },
  ".cm-line": { padding: "0 12px" },
});

export type SqlTokenSegment = {
  text: string;
  className?: string;
};

export function highlightSqlSegments(source: string): SqlTokenSegment[] {
  if (!source) return [];
  const tree = corpusDialect.language.parser.parse(source);
  const segments: SqlTokenSegment[] = [];
  let cursor = 0;

  highlightTree(tree, sqlTagHighlighter, (from, to, classes) => {
    if (from > cursor) {
      segments.push({ text: source.slice(cursor, from) });
    }
    if (to > from) {
      segments.push({ text: source.slice(from, to), className: classes });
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

function canMountCodeMirror(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof Range !== "undefined" &&
    typeof Range.prototype.getClientRects === "function"
  );
}

export type SqlFieldProps = {
  id?: string;
  label: string;
  value: string;
  onChange: (value: string) => void;
  onSubmit?: () => void;
  tables?: TableInfo[];
  views?: ViewInfo[];
  disabled?: boolean;
  placeholder?: string;
  className?: string;
};

export function SqlField({
  id,
  label,
  value,
  onChange,
  onSubmit,
  tables = NO_TABLES,
  views = NO_VIEWS,
  disabled = false,
  placeholder,
  className,
}: SqlFieldProps) {
  const interactive = canMountCodeMirror();
  const extensions = useMemo(
    () => (interactive ? [...createSqlExtensions(tables, views), compactFieldTheme] : []),
    [interactive, tables, views],
  );

  if (!interactive) {
    return (
      <textarea
        id={id}
        aria-label={label}
        rows={6}
        value={value}
        disabled={disabled}
        spellCheck={false}
        placeholder={placeholder}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (onSubmit && (event.metaKey || event.ctrlKey) && event.key === "Enter") {
            event.preventDefault();
            onSubmit();
          }
        }}
        className={cn(
          "w-full rounded-[var(--control-radius)] border border-input bg-panel px-3 py-2 font-mono text-xs leading-relaxed shadow-xs transition-[color,box-shadow] outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:opacity-50",
          className,
        )}
      />
    );
  }

  return (
    <div
      className={cn(
        "h-36 overflow-hidden rounded-[var(--control-radius)] border border-input bg-panel shadow-xs transition-[color,box-shadow] focus-within:border-ring focus-within:ring-3 focus-within:ring-ring/50",
        disabled && "pointer-events-none opacity-50",
        className,
      )}
    >
      <CodeEditor
        id={id}
        label={label}
        value={value}
        onChange={onChange}
        onSubmit={onSubmit}
        extensions={extensions}
        readOnly={disabled}
        placeholder={placeholder}
        className="h-full"
      />
    </div>
  );
}
