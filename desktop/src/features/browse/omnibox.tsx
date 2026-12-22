import { Globe, RotateCw, Search, X } from "lucide-react";
import { type RefObject, useRef, useState } from "react";
import { cn } from "cn";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import { shortcut } from "@/lib/native";
import { detectUrlCandidate } from "./history";

export type OmniboxInputProps = {
  value: string;
  onChange: (value: string) => void;
  onSubmit: (value: string) => void;
  onCancel: () => void;
  onEscape?: () => void;
  onBlur?: () => void;
  onReload?: () => void;
  canReload?: boolean;
  loading: boolean;
  placeholder?: string;
  inputRef?: RefObject<HTMLInputElement | null>;
  className?: string;
};

export function OmniboxInput({
  value,
  onChange,
  onSubmit,
  onCancel,
  onEscape,
  onBlur,
  onReload,
  canReload = false,
  loading,
  placeholder = "Enter a URL or search saved pages…",
  inputRef,
  className,
}: OmniboxInputProps) {
  const [focused, setFocused] = useState(false);
  const pointerFocusingRef = useRef(false);
  const skipNextMouseUpRef = useRef(false);
  const looksLikeUrl = detectUrlCandidate(value) !== null;

  return (
    <form
      role="search"
      className={cn(
        "flex h-8 min-w-0 items-center gap-2 rounded-full border border-border bg-card/70 px-3.5 transition-colors focus-within:border-input focus-within:bg-card",
        className,
      )}
      onFocus={() => setFocused(true)}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
          setFocused(false);
          onBlur?.();
        }
      }}
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit(value);
      }}
    >
      <span className="flex shrink-0 items-center text-muted-foreground" aria-hidden="true">
        {loading ? (
          <LoadingTiles />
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
        placeholder={placeholder}
        autoComplete="off"
        autoCapitalize="none"
        spellCheck={false}
        value={value}
        onMouseDown={(event) => {
          pointerFocusingRef.current = document.activeElement !== event.currentTarget;
        }}
        onFocus={(event) => {
          if (event.currentTarget.value.length > 0) {
            event.currentTarget.select();
            if (pointerFocusingRef.current) {
              skipNextMouseUpRef.current = true;
            }
          }
          pointerFocusingRef.current = false;
        }}
        onMouseUp={(event) => {
          if (skipNextMouseUpRef.current) {
            skipNextMouseUpRef.current = false;
            event.preventDefault();
          }
        }}
        onBlur={() => {
          pointerFocusingRef.current = false;
          skipNextMouseUpRef.current = false;
        }}
        onKeyDown={(event) => {
          skipNextMouseUpRef.current = false;
          if (event.key === "Escape" && !loading && onEscape) {
            event.preventDefault();
            onEscape();
            event.currentTarget.blur();
          }
        }}
        onChange={(event) => onChange(event.target.value)}
        className={`h-full min-w-0 flex-1 bg-transparent py-0 leading-none text-foreground outline-none placeholder:text-muted-foreground ${
          looksLikeUrl ? "type-telemetry text-[12px]" : "text-[13px]"
        }`}
      />
      {loading ? (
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
      ) : (
        <div className="flex shrink-0 items-center gap-0.5">
          {value.length > 0 && (focused || !canReload) && (
            <Button
              type="button"
              variant="ghost"
              size="icon-xs"
              aria-label="Clear"
              title="Clear"
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => {
                onChange("");
                inputRef?.current?.focus();
              }}
              className="rounded-full"
            >
              <X />
            </Button>
          )}
          {canReload && onReload ? (
            <Button
              type="button"
              variant="ghost"
              size="icon-xs"
              aria-label="Reload"
              title="Reload saved page"
              onClick={onReload}
              className="rounded-full text-muted-foreground hover:text-foreground"
            >
              <RotateCw />
            </Button>
          ) : value.length === 0 && !focused ? (
            <span className="shrink-0 text-muted-foreground" aria-hidden="true">
              <Kbd>{shortcut("L")}</Kbd>
            </span>
          ) : null}
        </div>
      )}
    </form>
  );
}
