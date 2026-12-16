import { ChevronRight, SquareTerminal } from "lucide-react";
import { Fragment, useContext, useLayoutEffect, useRef, useState } from "react";
import { useOpenQuery } from "@/app/session";
import { PropertyList } from "@/components/layout/screen";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import type { Value } from "@/lib/control";
import { Lookup, Portion, Status, useRead } from "./reads";
import { type Capture, cellsSql, columns, documentSql, matchingSql, nodesSql, type Structure, type Tree } from "./sql";

type Selection = { key: string; structure: Structure; keyboard: boolean };
type DocumentProps = { site: string; id: string };
type Selectable = DocumentProps & { selected?: string; select: (value?: Selection) => void };

export function Elements({ site, url, item }: { site: string; url: string; item: Capture }) {
  return (
    <>
      <div className="mb-4 border-b pb-4">
        <PropertyList rows={[
          ["URL", url], ["Observed", <Timestamp value={item.time} />], ["Outcome", item.outcome], ["Flags", item.flags || "None"],
          ["Content type", item.media || "Not recorded"], ["Capture ID", item.id], ["Crawl", item.crawl], ["Fetcher", item.peer],
        ]} />
      </div>
      {item.redirect ? <p className="wrap-anywhere select-text">Redirect to {item.redirect}</p> : null}
      {!item.body ? <p>No document text was kept for this capture.</p>
        : item.format === "unparsed" ? <p>No parser reads this format.</p>
        : <Document site={site} id={item.id} format={String(item.format)} />}
    </>
  );
}

function Document({ site, id, format }: DocumentProps & { format: string }) {
  const document = useRead(documentSql(site, id));
  const [tree, setTree] = useState<Tree>(format === "json" ? "json" : "dom");
  const [selection, select] = useState<Selection>();
  const props = { site, id, selected: selection?.key, select };
  const row = document.data?.rows[0];
  return (
    <Status label="Document" query={document}>
      {document.isSuccess && (!row ? <p>No indexed document yet. Check indexing progress.</p>
        : row[0] ? <p role="alert" className="text-destructive-foreground select-text">Parsing failed: {row[0]}</p> : <>
          {(format === "html" || format === "xml") && <div className="my-2 flex w-fit rounded-md border bg-accent p-0.5" role="group" aria-label="Structure">
            {(["dom", "json"] as const).map((kind) => (
              <Button key={kind} size="xs" aria-pressed={tree === kind} variant="ghost" className="aria-pressed:bg-panel aria-pressed:shadow-xs"
                onClick={() => { if (kind !== tree) { setTree(kind); select(undefined); } }}>
                {kind === "dom" ? "DOM" : "Embedded JSON"}
              </Button>
            ))}
          </div>}
          {format === "csv" || format === "tsv" ? <Cells {...props} /> : <Nodes key={tree} {...props} tree={tree} parent={null} />}
          {selection && <Find site={site} selection={selection} />}
        </>)}
    </Status>
  );
}

function Find({ site, selection }: { site: string; selection: Selection }) {
  const { structure } = selection;
  const button = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (selection.keyboard) button.current?.focus({ preventScroll: true });
  }, [selection]);
  const { scope } = useContext(Lookup)!;
  const openQuery = useOpenQuery("/explore", scope);
  const [what, label] = "tag" in structure ? ["elements", `<${structure.tag}>`]
    : "path" in structure ? ["paths", structure.path] : ["cells", `Column ${structure.column}`];
  return (
    <div className="sticky -bottom-4 z-10 -mx-4 mt-4 px-4 flex flex-wrap items-center justify-between gap-2 border-t bg-panel py-3">
      <span className="min-w-0 flex-1 truncate text-xs" title={label}><code>{label}</code> · Across {site}</span>
      <Button ref={button} size="sm" onClick={() => openQuery(matchingSql(site, structure))}><SquareTerminal />Find matching {what} in SQL</Button>
    </div>
  );
}

const choice = "rounded px-1.5 py-1 text-left wrap-anywhere whitespace-pre-wrap hover:bg-accent aria-pressed:bg-selected";

function preview(value: Value) {
  const chars = Array.from(String(value ?? ""));
  return chars.length > 2048 ? chars.slice(0, 2048).join("") + "…" : chars.join("");
}

function keyName(path: string, indices: string) {
  const names: (string | null)[] = JSON.parse(path);
  if (!names.length) return "$";
  const key = names.at(-1);
  return key === null ? `[${JSON.parse(indices).at(-1)}]` : JSON.stringify(key);
}

type NodesProps = Selectable & { tree: Tree; parent: number | null };

function Nodes(props: NodesProps) {
  const { site, id, tree, parent } = props;
  return (
    <Portion label={tree === "dom" ? "DOM nodes" : "JSON values"} onMove={() => props.select()} sql={(offset) => nodesSql(site, id, tree, parent, offset)}>
      {(rows) => rows.map((row) => <Node key={String(row[0])} {...props} row={row} />)}
    </Portion>
  );
}

function Attributes({ value }: { value: Value }) {
  if (value === null) return <> [Large attributes omitted]</>;
  try {
    const attributes = Object.entries(JSON.parse(String(value)));
    return attributes.map(([name, text]) => <Fragment key={name}>
      {" "}<span className="text-attribute">{name}</span>=<span className="text-string">"{String(text)}"</span>
    </Fragment>);
  } catch {
    return <> [Unreadable attributes]</>;
  }
}

const jsonColours: Record<string, string> = {
  string: "text-string",
  number: "text-number",
  boolean: "text-tag",
  null: "text-muted-foreground italic",
};

export function Node({ row, ...props }: NodesProps & { row: Value[] }) {
  const [open, setOpen] = useState(false);
  const [index, kind, name, endOrIndices, attributesOrScript, value] = row;
  const dom = props.tree === "dom";
  const expandable = dom ? Number(endOrIndices) > Number(index) : kind === "array" || kind === "object";
  const key = `${props.tree}:${index}`;
  const label = dom ? kind === "element" ? `<${name}>` : String(kind) : keyName(String(name), String(endOrIndices));
  const content = dom ? kind === "element" ? (
    <span className="text-muted-foreground">&lt;<span className="text-tag">{name}</span><Attributes value={attributesOrScript} />&gt;</span>
  ) : <><span className="text-muted-foreground">{label}</span> {preview(value)}</> : (
    <span className="text-muted-foreground">
      {props.parent === null && attributesOrScript !== null && `Script ${attributesOrScript} · `}
      <span className="text-attribute">{label}</span>: <span className={jsonColours[String(kind)]}>{preview(value) || kind}</span>
    </span>
  );
  return (
    <div>
      <div className="flex items-start rounded font-mono text-xs hover:bg-accent has-[[aria-pressed=true]]:bg-selected">
        {expandable ? <button aria-label={`Children of ${label}`} aria-expanded={open} className="shrink-0 rounded p-1 text-muted-foreground hover:text-foreground" onClick={() => setOpen(!open)}>
          <ChevronRight className={`size-4 ${open ? "rotate-90" : ""}`} />
        </button> : <span className="w-6 shrink-0" />}
        {dom && kind !== "element" ? <span className="px-1.5 py-1 wrap-anywhere whitespace-pre-wrap select-text">{content}</span>
          : <button className={`${choice} min-w-0 flex-1`} aria-pressed={props.selected === key}
            onClick={(event) => props.select({ key, keyboard: event.detail === 0, structure: dom ? { tag: String(name) } : { path: String(name) } })}>{content}</button>}
      </div>
      {open && <div className="ml-3 border-l pl-1.5"><Nodes {...props} parent={Number(index)} /></div>}
    </div>
  );
}

function Cells({ site, id, selected, select }: Selectable) {
  const [first, setFirst] = useState(1);
  function showColumns(column: number) {
    select();
    setFirst(column);
  }
  return (
    <Portion label="Rows" onMove={() => select()} sql={(offset) => cellsSql(site, id, first, offset)}>
      {(rows) => {
        const width = Math.max(...rows.map((row) => Number(row[1])));
        return <>
          <div className="my-2 flex gap-2">
            <Button size="xs" variant="outline" disabled={first === 1} onClick={() => showColumns(first - columns)}>Previous columns</Button>
            <Button size="xs" variant="outline" disabled={first + columns > width} onClick={() => showColumns(first + columns)}>Next columns</Button>
          </div>
          {first > 1 && first > width ? <p>These rows are shorter. Choose Previous columns to see their cells.</p> : <div className="overflow-auto">
            <table className="w-full text-left font-mono text-xs">
              <thead><tr><th>Row</th>{Array.from({ length: Math.min(columns, width - first + 1) }, (_, i) => <th key={i}>{first + i}</th>)}</tr></thead>
              <tbody>{rows.map(([index, length, ...cells]) => (
                <tr key={String(index)} className="border-t">
                  <th scope="row">{index}</th>
                  {cells.slice(0, Math.max(0, Number(length) - first + 1)).map((value, i) => {
                    const key = `${index}:${first + i}`;
                    return <td key={key} className="min-w-20">
                      <button className={`${choice} w-full`} aria-pressed={selected === key} onClick={(event) => select({ key, keyboard: event.detail === 0, structure: { column: first + i } })}>
                        {preview(value) || <span className="text-muted-foreground">Empty</span>}
                      </button>
                    </td>;
                  })}
                </tr>
              ))}</tbody>
            </table>
          </div>}
        </>;
      }}
    </Portion>
  );
}
