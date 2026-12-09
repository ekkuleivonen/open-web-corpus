type SqlEditorProps = {
  value: string;
  onChange: (value: string) => void;
  onRun: () => void;
};

export function SqlEditor({ value, onChange, onRun }: SqlEditorProps) {
  return (
    <textarea
      value={value}
      onChange={(event) => onChange(event.target.value)}
      onKeyDown={(event) => {
        if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
          event.preventDefault();
          onRun();
        }
      }}
      spellCheck={false}
      autoCorrect="off"
      autoCapitalize="off"
      aria-label="SQL query"
      placeholder="SELECT site, host, pages FROM hosts ORDER BY pages DESC"
      className="h-40 w-full shrink-0 resize-none border-b bg-transparent px-4 py-3 font-mono text-xs leading-relaxed outline-none placeholder:text-muted-foreground"
    />
  );
}
