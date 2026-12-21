import { ArrowLeft, ArrowRight, Globe, Loader2, RotateCw, Search, X } from "lucide-react";
import { type RefObject, useState } from "react";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import { isMac, shortcut } from "@/lib/native";
import { detectUrlCandidate } from "./history";

export type OmniboxProps = {
  value: string;
  onChange: (value: string) => void;
  onSubmit: (value: string) => void;
  onBack: () => void;
  onForward: () => void;
  onRefresh: () => void;
  onCancel: () => void;
  canBack: boolean;
  canForward: boolean;
  canRefresh: boolean;
  loading: boolean;
  inputRef?: RefObject<HTMLInputElement | null>;
};

export function Omnibox({
  value,
  onChange,
  onSubmit,
  onBack,
  onForward,
  onRefresh,
  onCancel,
  canBack,
  canForward,
  canRefresh,
  loading,
  inputRef,
}: OmniboxProps) {
  const [focused, setFocused] = useState(false);
  const looksLikeUrl = detectUrlCandidate(value) !== null;
  const backTitle = isMac ? "Back (⌘[)" : "Back (Alt+←)";
  const forwardTitle = isMac ? "Forward (⌘])" : "Forward (Alt+→)";

  return (
    <header data-tauri-drag-region className="flex h-13 shrink-0 items-center gap-2 border-b bg-background px-4">
      <div className="flex shrink-0 items-center gap-0.5">
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label="Back"
          title={backTitle}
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
          title={forwardTitle}
          disabled={!canForward}
          onClick={onForward}
        >
          <ArrowRight />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label="Reload"
          title="Reload"
          disabled={!canRefresh || loading}
          onClick={onRefresh}
        >
          <RotateCw />
        </Button>
      </div>
      <form
        role="search"
        className="flex h-8 min-w-0 flex-1 max-w-3xl items-center gap-2 rounded-[var(--control-radius)] border border-input bg-background px-2.5 transition-[border-color,box-shadow] focus-within:border-ring focus-within:ring-2 focus-within:ring-ring/24"
        onSubmit={(event) => {
          event.preventDefault();
          onSubmit(value);
        }}
      >
        <span className="flex shrink-0 items-center text-muted-foreground" aria-hidden="true">
          {loading ? (
            <Loader2 className="size-3.5 animate-spin" />
          ) : looksLikeUrl ? (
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
          onFocus={() => setFocused(true)}
          onBlur={() => setFocused(false)}
          onChange={(event) => onChange(event.target.value)}
          className="h-full min-w-0 flex-1 bg-transparent py-0 text-[13px] leading-none text-foreground outline-none placeholder:text-muted-foreground"
        />
        {loading ? (
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            aria-label="Cancel query"
            title="Cancel query"
            onClick={onCancel}
          >
            <X />
          </Button>
        ) : value.length > 0 ? (
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            aria-label="Clear"
            title="Clear"
            onClick={() => {
              onChange("");
              inputRef?.current?.focus();
            }}
          >
            <X />
          </Button>
        ) : !focused ? (
          <span className="shrink-0 text-muted-foreground" aria-hidden="true">
            <Kbd>{shortcut("L")}</Kbd>
          </span>
        ) : null}
      </form>
    </header>
  );
}
