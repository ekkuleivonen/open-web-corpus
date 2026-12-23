import { ArrowUpRight, Check, Copy } from "lucide-react";
import { marked, type Token, type Tokens } from "marked";
import { Fragment, memo, type ReactNode, useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import { SqlCode } from "@/features/query/sql-code";
import { copyText } from "@/lib/native";

function isSafeHttpUrl(href: string): boolean {
  return /^https?:\/\//i.test(href.trim());
}

function isSqlLanguage(lang: string): boolean {
  return /^(sql|sqlite|postgres|postgresql|duckdb)$/i.test(lang.trim());
}

export function splitStreamingMarkdown(text: string, streaming: boolean): { settled: string; tail: string } {
  if (!streaming || text.length === 0) {
    return { settled: text, tail: "" };
  }

  const lines = text.split("\n");
  let inFence = false;
  let fenceChar = "";
  let fenceLen = 0;
  let offset = 0;
  let lastSplit = 0;

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    const nextOffset = offset + line.length + (i < lines.length - 1 ? 1 : 0);
    const trimmed = line.trimStart();

    if (!inFence) {
      const openMatch = /^(`{3,}|~{3,})/.exec(trimmed);
      if (openMatch) {
        inFence = true;
        fenceChar = openMatch[1][0];
        fenceLen = openMatch[1].length;
        offset = nextOffset;
        continue;
      }
    } else {
      const closePattern = fenceChar === "`" ? /^`{3,}\s*$/ : /^~{3,}\s*$/;
      if (closePattern.test(trimmed) && trimmed.trim().length >= fenceLen) {
        inFence = false;
        fenceChar = "";
        fenceLen = 0;
      }
      offset = nextOffset;
      continue;
    }

    if (line.trim() === "" && i + 1 < lines.length) {
      const nextLine = lines[i + 1];
      const nextTrimmed = nextLine.trim();
      if (
        nextTrimmed.length > 0 &&
        !/^\s{2,}/.test(nextLine) &&
        !/^[-*+]\s+/.test(nextTrimmed) &&
        !/^\d+\.\s+/.test(nextTrimmed)
      ) {
        lastSplit = nextOffset;
      }
    }

    offset = nextOffset;
  }

  if (lastSplit === 0) {
    return { settled: "", tail: text };
  }

  return {
    settled: text.slice(0, lastSplit),
    tail: text.slice(lastSplit),
  };
}

function CodeBlock({
  lang,
  code,
  onOpenSql,
}: {
  lang: string;
  code: string;
  onOpenSql?: (sql: string, newResearch?: boolean) => void;
}) {
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1500);
    return () => window.clearTimeout(timer);
  }, [copied]);

  const normalizedLang = lang.trim().toLowerCase();
  const isSql = isSqlLanguage(normalizedLang);
  const showSqlAction = Boolean(onOpenSql) && isSql;
  const headerLabel = normalizedLang === "sql" ? "SQL" : normalizedLang || "text";

  return (
    <div className="agent-stream-block overflow-hidden rounded-lg border border-border/70 bg-panel">
      <div className="flex items-center justify-between gap-2 border-b border-border/60 px-3 py-1.5">
        <span className="font-mono text-[11px] text-muted-foreground">{headerLabel}</span>
        <div className="flex items-center gap-1">
          {showSqlAction && onOpenSql && (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              onClick={(event) => onOpenSql(code, event.metaKey || event.ctrlKey)}
              className="h-5 gap-1.5 px-1.5 text-[11px] text-muted-foreground hover:text-foreground"
            >
              Open in SQL
              <ArrowUpRight className="size-3" />
            </Button>
          )}
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onClick={() => {
              copyText(code);
              setCopied(true);
            }}
            className="h-5 gap-1.5 px-1.5 text-[11px] text-muted-foreground hover:text-foreground"
          >
            {copied ? <Check className="size-3" /> : <Copy className="size-3" />}
            {copied ? "Copied" : "Copy"}
          </Button>
        </div>
      </div>
      {isSql ? (
        <SqlCode sql={code} className="px-3 py-2.5" />
      ) : (
        <pre className="overflow-x-auto px-3 py-2.5 font-mono text-xs leading-relaxed text-foreground select-text">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}

function renderInlineTokens(
  tokens: readonly Token[] | undefined,
  onOpenUrl: (url: string, newResearch?: boolean) => void,
  keyPrefix: string,
): ReactNode[] {
  if (!tokens || tokens.length === 0) return [];
  return tokens.map((token, index) => {
    const key = `${keyPrefix}-${index}`;
    switch (token.type) {
      case "text": {
        const textToken = token as Tokens.Text;
        if (textToken.tokens && textToken.tokens.length > 0) {
          return <Fragment key={key}>{renderInlineTokens(textToken.tokens, onOpenUrl, key)}</Fragment>;
        }
        return <Fragment key={key}>{textToken.text}</Fragment>;
      }
      case "escape": {
        return <Fragment key={key}>{(token as Tokens.Escape).text}</Fragment>;
      }
      case "strong": {
        const strongToken = token as Tokens.Strong;
        return (
          <strong key={key} className="font-semibold text-foreground">
            {renderInlineTokens(strongToken.tokens, onOpenUrl, key)}
          </strong>
        );
      }
      case "em": {
        const emToken = token as Tokens.Em;
        return (
          <em key={key} className="italic">
            {renderInlineTokens(emToken.tokens, onOpenUrl, key)}
          </em>
        );
      }
      case "del": {
        const delToken = token as Tokens.Del;
        return (
          <del key={key} className="text-muted-foreground line-through">
            {renderInlineTokens(delToken.tokens, onOpenUrl, key)}
          </del>
        );
      }
      case "codespan": {
        const codeToken = token as Tokens.Codespan;
        return (
          <code key={key} className="rounded bg-accent px-[3px] py-px font-mono text-[12px] dark:bg-white/8">
            {codeToken.text}
          </code>
        );
      }
      case "br": {
        return <br key={key} />;
      }
      case "link": {
        const linkToken = token as Tokens.Link;
        const href = (linkToken.href ?? "").trim();
        const label =
          linkToken.tokens && linkToken.tokens.length > 0
            ? renderInlineTokens(linkToken.tokens, onOpenUrl, key)
            : linkToken.text;
        if (!isSafeHttpUrl(href)) {
          return <Fragment key={key}>{label}</Fragment>;
        }
        const autolink = href === linkToken.text;
        return (
          <button
            key={key}
            type="button"
            onClick={(event) => onOpenUrl(href, event.metaKey || event.ctrlKey)}
            title={`Browse ${href}`}
            className={
              autolink
                ? "inline-flex items-baseline gap-0.5 text-left font-mono text-[12px] text-info-foreground underline decoration-info-foreground/50 underline-offset-2 hover:decoration-current"
                : "inline-flex items-baseline gap-0.5 text-left font-medium text-info-foreground underline decoration-info-foreground/50 underline-offset-2 hover:decoration-current"
            }
          >
            <span>{label}</span>
            {!autolink && <ArrowUpRight className="inline size-3 shrink-0 self-center" aria-hidden="true" />}
          </button>
        );
      }
      case "image": {
        const imgToken = token as Tokens.Image;
        return <Fragment key={key}>{imgToken.text || imgToken.href}</Fragment>;
      }
      case "html": {
        return <Fragment key={key}>{(token as Tokens.HTML).text}</Fragment>;
      }
      default: {
        return <Fragment key={key}>{token.raw}</Fragment>;
      }
    }
  });
}

function alignClass(align: "center" | "left" | "right" | null): string {
  if (align === "right") return "text-right";
  if (align === "center") return "text-center";
  return "text-left";
}

function renderListItem(
  item: Tokens.ListItem,
  onOpenUrl: (url: string, newResearch?: boolean) => void,
  onOpenSql: ((sql: string, newResearch?: boolean) => void) | undefined,
  key: string,
): ReactNode {
  const children: ReactNode[] = [];
  for (let i = 0; i < item.tokens.length; i += 1) {
    const child = item.tokens[i];
    const childKey = `${key}-${i}`;
    if (child.type === "text") {
      const textChild = child as Tokens.Text;
      children.push(
        <span key={childKey}>
          {textChild.tokens ? renderInlineTokens(textChild.tokens, onOpenUrl, childKey) : textChild.text}
        </span>,
      );
    } else if (child.type === "list") {
      children.push(renderBlockToken(child, onOpenUrl, onOpenSql, childKey, false));
    } else if (child.type === "paragraph") {
      const pChild = child as Tokens.Paragraph;
      children.push(
        <p key={childKey} className="leading-relaxed">
          {renderInlineTokens(pChild.tokens, onOpenUrl, childKey)}
        </p>,
      );
    } else {
      children.push(renderBlockToken(child, onOpenUrl, onOpenSql, childKey, false));
    }
  }

  return (
    <li key={key} className="space-y-1">
      {item.task && (
        <input
          type="checkbox"
          checked={Boolean(item.checked)}
          readOnly
          disabled
          className="mr-1.5 align-middle"
        />
      )}
      {children}
    </li>
  );
}

function renderBlockToken(
  token: Token,
  onOpenUrl: (url: string, newResearch?: boolean) => void,
  onOpenSql: ((sql: string, newResearch?: boolean) => void) | undefined,
  key: string,
  animate: boolean,
): ReactNode {
  const animClass = animate ? "agent-stream-block" : "";

  switch (token.type) {
    case "space": {
      return null;
    }
    case "heading": {
      const heading = token as Tokens.Heading;
      const content = renderInlineTokens(heading.tokens, onOpenUrl, key);
      const cls =
        heading.depth === 1
          ? `${animClass} not-first:mt-2 text-[17px] font-semibold text-foreground`
          : heading.depth === 2
            ? `${animClass} not-first:mt-2 text-[16px] font-semibold text-foreground`
            : heading.depth === 3
              ? `${animClass} not-first:mt-2 text-[15px] font-semibold text-foreground`
              : `${animClass} not-first:mt-2 text-[14px] font-semibold text-foreground`;
      if (heading.depth === 1) return <h1 key={key} className={cls}>{content}</h1>;
      if (heading.depth === 2) return <h2 key={key} className={cls}>{content}</h2>;
      if (heading.depth === 3) return <h3 key={key} className={cls}>{content}</h3>;
      return <h4 key={key} className={cls}>{content}</h4>;
    }
    case "paragraph": {
      const paragraph = token as Tokens.Paragraph;
      return (
        <p key={key} className={`${animClass} leading-relaxed`}>
          {renderInlineTokens(paragraph.tokens, onOpenUrl, key)}
        </p>
      );
    }
    case "blockquote": {
      const quote = token as Tokens.Blockquote;
      return (
        <blockquote key={key} className={`${animClass} space-y-1.5 border-l-2 border-border pl-3 text-muted-foreground`}>
          {quote.tokens.map((child, idx) => renderBlockToken(child, onOpenUrl, onOpenSql, `${key}-${idx}`, false))}
        </blockquote>
      );
    }
    case "list": {
      const list = token as Tokens.List;
      if (list.ordered) {
        return (
          <ol
            key={key}
            start={typeof list.start === "number" ? list.start : undefined}
            className={`${animClass} list-decimal space-y-1 pl-5`}
          >
            {list.items.map((item, idx) => renderListItem(item, onOpenUrl, onOpenSql, `${key}-${idx}`))}
          </ol>
        );
      }
      return (
        <ul key={key} className={`${animClass} list-disc space-y-1 pl-5`}>
          {list.items.map((item, idx) => renderListItem(item, onOpenUrl, onOpenSql, `${key}-${idx}`))}
        </ul>
      );
    }
    case "code": {
      const code = token as Tokens.Code;
      return <CodeBlock key={key} lang={code.lang ?? ""} code={code.text} onOpenSql={onOpenSql} />;
    }
    case "table": {
      const table = token as Tokens.Table;
      return (
        <div key={key} className={`${animClass} my-1 overflow-x-auto`}>
          <table className="w-full border-collapse text-[13px] tabular-nums">
            <thead>
              <tr className="border-b border-border text-xs font-medium text-muted-foreground">
                {table.header.map((cell, colIndex) => (
                  <th
                    key={`${key}-h-${colIndex}`}
                    className={`px-2.5 py-1.5 font-medium ${alignClass(table.align[colIndex] ?? null)}`}
                  >
                    {renderInlineTokens(cell.tokens, onOpenUrl, `${key}-h-${colIndex}`)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {table.rows.map((row, rowIndex) => (
                <tr key={`${key}-r-${rowIndex}`} className="border-b border-border/50 last:border-b-0">
                  {row.map((cell, colIndex) => (
                    <td
                      key={`${key}-r-${rowIndex}-c-${colIndex}`}
                      className={`px-2.5 py-1.5 ${alignClass(table.align[colIndex] ?? null)}`}
                    >
                      {renderInlineTokens(cell.tokens, onOpenUrl, `${key}-r-${rowIndex}-c-${colIndex}`)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    }
    case "hr": {
      return <hr key={key} className={`${animClass} my-3 border-border/60`} />;
    }
    case "html": {
      const html = token as Tokens.HTML;
      const trimmed = html.text.trim();
      if (!trimmed) return null;
      return (
        <p key={key} className={`${animClass} font-mono text-xs text-muted-foreground`}>
          {trimmed}
        </p>
      );
    }
    case "text": {
      const textToken = token as Tokens.Text;
      return (
        <p key={key} className={`${animClass} leading-relaxed`}>
          {textToken.tokens ? renderInlineTokens(textToken.tokens, onOpenUrl, key) : textToken.text}
        </p>
      );
    }
    default: {
      return (
        <p key={key} className={`${animClass} leading-relaxed`}>
          {token.raw}
        </p>
      );
    }
  }
}

const MarkdownTokenGroup = memo(function MarkdownTokenGroup({
  source,
  prefix,
  onOpenUrl,
  onOpenSql,
}: {
  source: string;
  prefix: string;
  onOpenUrl: (url: string, newResearch?: boolean) => void;
  onOpenSql?: (sql: string, newResearch?: boolean) => void;
}) {
  const tokens = useMemo(() => (source ? marked.lexer(source, { gfm: true }) : []), [source]);
  if (tokens.length === 0) return null;
  return (
    <>
      {tokens.map((token, index) => renderBlockToken(token, onOpenUrl, onOpenSql, `${prefix}-${index}`, true))}
    </>
  );
});

export function AssistantMarkdown({
  text,
  streaming = false,
  compact = false,
  onOpenUrl,
  onOpenSql,
}: {
  text: string;
  streaming?: boolean;
  compact?: boolean;
  onOpenUrl: (url: string, newResearch?: boolean) => void;
  onOpenSql?: (sql: string, newResearch?: boolean) => void;
}) {
  const { settled, tail } = useMemo(() => splitStreamingMarkdown(text, streaming), [text, streaming]);

  return (
    <div
      className={
        compact
          ? "space-y-2 text-[13px] leading-relaxed text-foreground select-text"
          : "space-y-2.5 text-[14px] leading-relaxed text-foreground select-text"
      }
    >
      {settled && (
        <MarkdownTokenGroup source={settled} prefix="s" onOpenUrl={onOpenUrl} onOpenSql={onOpenSql} />
      )}
      {tail && (
        <MarkdownTokenGroup source={tail} prefix="t" onOpenUrl={onOpenUrl} onOpenSql={onOpenSql} />
      )}
    </div>
  );
}
