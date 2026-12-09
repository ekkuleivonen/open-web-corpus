import { Play } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";

type SqlEditorProps = {
  value: string;
  onChange: (value: string) => void;
  onRun: () => void;
  running: boolean;
};

export function SqlEditor({ value, onChange, onRun, running }: SqlEditorProps) {
  return (
    <div className="space-y-2">
      <Textarea
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
            event.preventDefault();
            onRun();
          }
        }}
        spellCheck={false}
        className="min-h-32 resize-y font-mono text-[13px] leading-relaxed"
        placeholder="SELECT site, host, pages FROM hosts ORDER BY pages DESC"
      />
      <div className="flex items-center justify-end gap-3">
        <span className="text-xs text-muted-foreground">⌘ Enter</span>
        <Button size="sm" onClick={onRun} disabled={running || value.trim() === ""}>
          <Play />
          Run
        </Button>
      </div>
    </div>
  );
}
