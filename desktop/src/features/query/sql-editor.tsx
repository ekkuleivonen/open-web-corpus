import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { PostgreSQL, sql } from "@codemirror/lang-sql";
import { bracketMatching, indentOnInput } from "@codemirror/language";
import { keymap } from "@codemirror/view";
import { type Ref, useMemo } from "react";
import { CodeEditor, type CodeEditorHandle } from "@/components/code-editor";
import { ResizeHandle, useResizableSize } from "@/components/layout/resizable";
import type { TableInfo } from "@/lib/control";
import { sqlHighlighting } from "./sql-theme";

const EDITOR_HEIGHT = { initial: 204, min: 72, max: 640 };

type SqlEditorProps = {
  ref?: Ref<CodeEditorHandle>;
  value: string;
  onChange: (value: string) => void;
  onRun: () => void;
  tables: TableInfo[];
};

export function SqlEditor({ ref, value, onChange, onRun, tables }: SqlEditorProps) {
  const { size: height, resize, commit, reset } = useResizableSize("sql-editor", EDITOR_HEIGHT);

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
    ];
  }, [tables]);

  return (
    <div style={{ height }} className="relative max-h-[65%] shrink-0 border-b">
      <CodeEditor
        ref={ref}
        label="SQL query"
        value={value}
        onChange={onChange}
        onSubmit={onRun}
        extensions={extensions}
        placeholder="SELECT site, host, pages FROM hosts ORDER BY pages DESC"
        autoFocus
        className="h-full"
      />
      <ResizeHandle edge="bottom" size={height} onResize={resize} onCommit={commit} onReset={reset} label="Resize editor" />
    </div>
  );
}
