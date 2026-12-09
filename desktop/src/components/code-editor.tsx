import { useRef } from "react";
import { cn } from "cn";

type CodeEditorProps = {
  value: string;
  onChange: (value: string) => void;
  readOnly?: boolean;
  label: string;
  className?: string;
};

export function CodeEditor({ value, onChange, readOnly, label, className }: CodeEditorProps) {
  const gutter = useRef<HTMLDivElement>(null);
  const lineCount = value.split("\n").length;

  return (
    <div className={cn("flex min-h-0 flex-1 font-mono text-xs leading-5", className)}>
      <div
        ref={gutter}
        aria-hidden
        className="w-12 shrink-0 overflow-hidden border-r py-3 pr-3 text-right text-muted-foreground/60 tabular-nums"
      >
        {Array.from({ length: lineCount }, (_, index) => (
          <div key={index}>{index + 1}</div>
        ))}
      </div>
      <textarea
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onScroll={(event) => {
          if (gutter.current) gutter.current.scrollTop = event.currentTarget.scrollTop;
        }}
        readOnly={readOnly}
        spellCheck={false}
        autoCorrect="off"
        autoCapitalize="off"
        aria-label={label}
        wrap="off"
        className="min-w-0 flex-1 resize-none bg-transparent px-4 py-3 outline-none"
      />
    </div>
  );
}
