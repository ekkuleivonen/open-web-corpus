import { EditorView } from "@codemirror/view";
import { type ReactNode, type Ref, useMemo } from "react";
import { CodeEditor, type CodeEditorHandle } from "@/components/code-editor";
import { ResizeHandle, useResizableSize } from "@/components/layout/resizable";
import { buildSqlSchema, createSqlExtensions } from "@/features/query/sql-code";
import type { TableInfo, ViewInfo } from "@/lib/control";

export { buildSqlSchema };

const EDITOR_HEIGHT = { initial: 204, min: 72, max: 640 };
const NO_VIEWS: ViewInfo[] = [];
const roomForAction = EditorView.theme({ ".cm-content": { paddingBottom: "48px" } });

type SqlEditorProps = {
  ref?: Ref<CodeEditorHandle>;
  value: string;
  onChange: (value: string) => void;
  onRun: () => void;
  onSelectionChange?: (hasSelection: boolean) => void;
  tables: TableInfo[];
  views?: ViewInfo[];
  children?: ReactNode;
};

export function SqlEditor({
  ref,
  value,
  onChange,
  onRun,
  onSelectionChange,
  tables,
  views = NO_VIEWS,
  children,
}: SqlEditorProps) {
  const { size: height, resize, commit, reset } = useResizableSize("sql-editor", EDITOR_HEIGHT);

  const extensions = useMemo(() => [...createSqlExtensions(tables, views), roomForAction], [tables, views]);

  return (
    <div style={{ height }} className="relative max-h-[65%] shrink-0 border-b">
      <CodeEditor
        ref={ref}
        label="SQL"
        value={value}
        onChange={onChange}
        onSubmit={onRun}
        onSelectionChange={onSelectionChange}
        extensions={extensions}
        placeholder="SELECT site, host, pages FROM hosts ORDER BY pages DESC"
        autoFocus
        className="h-full"
      />
      <div className="absolute right-4 bottom-3 z-10">{children}</div>
      <ResizeHandle edge="bottom" size={height} onResize={resize} onCommit={commit} onReset={reset} label="Resize editor" />
    </div>
  );
}
