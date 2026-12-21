import { ArrowLeft, ArrowRight, Globe, Loader2, Search, X } from "lucide-react";
import type { RefObject } from "react";
import { Button } from "@/components/ui/button";

export type OmniboxProps = {
  value: string;
  onChange: (value: string) => void;
  onSubmit: (value: string) => void;
  onBack: () => void;
  onForward: () => void;
  onCancel: () => void;
  canBack: boolean;
  canForward: boolean;
  loading: boolean;
  isUrl?: boolean;
  inputRef?: RefObject<HTMLInputElement | null>;
};

export function Omnibox({
  value,
  onChange,
  onSubmit,
  onBack,
  onForward,
  onCancel,
  canBack,
  canForward,
  loading,
  isUrl = false,
  inputRef,
}: OmniboxProps) {
  return (
    <header data-tauri-drag-region className="flex h-13 shrink-0 items-center gap-2 border-b bg-background px-3">
      <div className="flex items-center gap-1">
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label="Back"
          title="Back"
          disabled={!canBack}
          onClick={onBack}
        >
          <ArrowLeft />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label="Forward"
          title="Forward"
          disabled={!canForward}
          onClick={onForward}
        >
          <ArrowRight />
        </Button>
      </div>
      <form
        role="search"
        className="flex min-w-0 flex-1 items-center gap-2 rounded-full border border-input bg-popover px-3 py-1 shadow-xs/5 transition-[border-color,box-shadow] focus-within:border-ring focus-within:ring-2 focus-within:ring-ring/24 dark:bg-input/32"
        onSubmit={(event) => {
          event.preventDefault();
          onSubmit(value);
        }}
      >
        <span className="flex shrink-0 items-center text-muted-foreground" aria-hidden="true">
          {loading ? (
            <Loader2 className="size-3.5 animate-spin" />
          ) : isUrl ? (
            <Globe className="size-3.5" />
          ) : (
            <Search className="size-3.5" />
          )}
        </span>
        <input
          ref={inputRef}
          type="text"
          aria-label="Address or query"
          placeholder="Enter a URL or search query…"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          value={value}
          onChange={(event) => onChange(event.target.value)}
          className="h-6 min-w-0 flex-1 bg-transparent text-[13px] text-foreground outline-none placeholder:text-muted-foreground"
        />
        {loading && (
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            aria-label="Cancel query"
            title="Cancel query"
            onClick={onCancel}
            className="rounded-full"
          >
            <X />
          </Button>
        )}
      </form>
    </header>
  );
}
