import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { PostgreSQL, sql } from "@codemirror/lang-sql";
import { bracketMatching, indentOnInput } from "@codemirror/language";
import { Prec } from "@codemirror/state";
import { keymap } from "@codemirror/view";
import { type Ref, useMemo, useRef } from "react";
import { CodeEditor, type CodeEditorHandle } from "@/components/code-editor";
import { ResizeHandle, useResizableSize } from "@/components/layout/resizable";
import type { TableInfo } from "@/lib/control";
import { sqlHighlighting } from "./sql-theme";

const EDITOR_HEIGHT = { initial: 176, min: 72, max: 640 };

type SqlEditorProps = {
  ref?: Ref<CodeEditorHandle>;
  value: string;
  onChange: (value: string) => void;
  onRun: () => void;
  tables: TableInfo[];
};

export function SqlEditor({ ref, value, onChange, onRun, tables }: SqlEditorProps) {
  const { size: height, resize, reset } = useResizableSize("sql-editor", EDITOR_HEIGHT);
  const run = useRef(onRun);
  run.current = onRun;

  const extensions = useMemo(() => {
    const schema = Object.fromEntries(tables.map((table) => [table.name, table.columns.map((column) => column.name)]));
    return [
      sql({ dialect: PostgreSQL, schema, upperCaseKeywords: true }),
      sqlHighlighting,
      indentOnInput(),
      bracketMatching(),
      closeBrackets(),
      autocompletion({ icons: false }),
      keymap.of([...closeBracketsKeymap, ...completionKeymap]),
      Prec.highest(
        keymap.of([
          {
            key: "Mod-Enter",
            run: () => {
              run.current();
              return true;
            },
          },
        ]),
      ),
    ];
  }, [tables]);

  return (
    <div style={{ height }} className="relative shrink-0 border-b">
      <CodeEditor
        ref={ref}
        label="SQL query"
        value={value}
        onChange={onChange}
        extensions={extensions}
        placeholder="SELECT site, host, pages FROM hosts ORDER BY pages DESC"
        autoFocus
        className="h-full"
      />
      <ResizeHandle edge="bottom" size={height} onResize={resize} onReset={reset} label="Resize editor" />
    </div>
  );
}
