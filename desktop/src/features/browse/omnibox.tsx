import { Globe, Loader2, Search, X } from "lucide-react";
import { type RefObject, useState } from "react";
import { cn } from "cn";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import { shortcut } from "@/lib/native";
import { detectUrlCandidate } from "./history";

export type OmniboxInputProps = {
  value: string;
  onChange: (value: string) => void;
  onSubmit: (value: string) => void;
  onCancel: () => void;
  loading: boolean;
  inputRef?: RefObject<HTMLInputElement | null>;
  className?: string;
};

export function OmniboxInput({
  value,
  onChange,
  onSubmit,
  onCancel,
  loading,
  inputRef,
  className,
}: OmniboxInputProps) {
  const [focused, setFocused] = useState(false);
  const looksLikeUrl = detectUrlCandidate(value) !== null;

  return (
    <form
      role="search"
      className={cn(
        "flex h-8 min-w-0 items-center gap-2 rounded-[var(--control-radius)] border border-input bg-background px-2.5 transition-[border-color,box-shadow] focus-within:border-ring focus-within:ring-2 focus-within:ring-ring/24",
        className,
      )}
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
  );
}
