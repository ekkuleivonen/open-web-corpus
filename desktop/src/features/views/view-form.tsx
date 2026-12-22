import { AlertTriangle, CheckCircle2, Sparkles } from "lucide-react";
import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useSaveView } from "@/features/views/queries";
import { stripViewSchema, validateViewName } from "@/features/views/view-helpers";
import type { Scope, ViewColumn, ViewInfo } from "@/lib/control";
import { formatDataType } from "@/lib/sql";

export type ViewFormProps = {
  scope: Scope;
  mode: "create" | "edit";
  initialName?: string;
  initialSql?: string;
  initialDescription?: string;
  initialColumns?: ViewColumn[];
  initialUses?: string[];
  initialUsedBy?: string[];
  onSaved: (view: ViewInfo) => void;
  onCancel: () => void;
};

function buildInitialColumnDescriptions(columns?: ViewColumn[]): Record<string, string> {
  const descriptions: Record<string, string> = {};
  if (!columns) return descriptions;
  for (const column of columns) {
    if (column.description) {
      descriptions[column.name] = column.description;
    }
  }
  return descriptions;
}

export function ViewForm({
  scope,
  mode,
  initialName = "",
  initialSql = "",
  initialDescription = "",
  initialColumns = [],
  initialUses = [],
  initialUsedBy = [],
  onSaved,
  onCancel,
}: ViewFormProps) {
  const saveView = useSaveView(scope);
  const [name, setName] = useState(() => stripViewSchema(initialName));
  const [description, setDescription] = useState(initialDescription);
  const [sql, setSql] = useState(initialSql);
  const [columnDescriptions, setColumnDescriptions] = useState<Record<string, string>>(() =>
    buildInitialColumnDescriptions(initialColumns),
  );
  const [inferredColumns, setInferredColumns] = useState<ViewColumn[]>(initialColumns);
  const [uses, setUses] = useState<string[]>(initialUses);
  const [usedBy, setUsedBy] = useState<string[]>(initialUsedBy);
  const [validatedSnapshot, setValidatedSnapshot] = useState<{ name: string; sql: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<"validate" | "save" | null>(null);

  const trimmedName = stripViewSchema(name);
  const trimmedSql = sql.trim();
  const nameError = name.length > 0 ? validateViewName(trimmedName) : null;
  const isValidatedCurrent =
    validatedSnapshot !== null &&
    validatedSnapshot.name === trimmedName &&
    validatedSnapshot.sql === trimmedSql;

  function collectColumnDescriptions(columns: ViewColumn[]): Record<string, string> {
    const out: Record<string, string> = {};
    const allowed = columns.length > 0 ? new Set(columns.map((column) => column.name)) : null;
    for (const [colName, raw] of Object.entries(columnDescriptions)) {
      const text = raw.trim();
      if (!text) continue;
      if (allowed && !allowed.has(colName)) continue;
      out[colName] = text;
    }
    return out;
  }

  async function runValidate() {
    const nameProblem = validateViewName(trimmedName);
    if (nameProblem) {
      setError(nameProblem);
      return;
    }
    if (!trimmedSql) {
      setError("Enter a SELECT query for this view.");
      return;
    }
    setError(null);
    setBusy("validate");
    try {
      const checked = await saveView.mutateAsync({
        name: trimmedName,
        sql: trimmedSql,
        description: description.trim(),
        column_descriptions: collectColumnDescriptions([]),
        dry_run: true,
      });
      setInferredColumns(checked.columns);
      setUses(checked.uses);
      setUsedBy(checked.used_by);
      setValidatedSnapshot({ name: trimmedName, sql: trimmedSql });
      setColumnDescriptions((current) => {
        const next = { ...current };
        for (const column of checked.columns) {
          if (next[column.name] === undefined && column.description) {
            next[column.name] = column.description;
          }
        }
        return next;
      });
    } catch (caught: unknown) {
      setError(caught instanceof Error ? caught.message : String(caught));
    } finally {
      setBusy(null);
    }
  }

  async function handleSubmit(event: FormEvent) {
    event.preventDefault();
    const nameProblem = validateViewName(trimmedName);
    if (nameProblem) {
      setError(nameProblem);
      return;
    }
    if (!trimmedSql) {
      setError("Enter a SELECT query for this view.");
      return;
    }
    setError(null);
    setBusy("save");
    try {
      const saved = await saveView.mutateAsync({
        name: trimmedName,
        sql: trimmedSql,
        description: description.trim(),
        column_descriptions: collectColumnDescriptions(inferredColumns),
        dry_run: false,
      });
      onSaved(saved);
    } catch (caught: unknown) {
      setError(caught instanceof Error ? caught.message : String(caught));
    } finally {
      setBusy(null);
    }
  }

  return (
    <form className="space-y-4" onSubmit={(event) => void handleSubmit(event)}>
      <div className="space-y-1.5">
        <Label htmlFor="view-name">Name</Label>
        <div className="flex items-center">
          <span className="flex h-8 items-center rounded-l-[var(--control-radius)] border border-r-0 border-input bg-muted/50 px-2.5 font-mono text-xs text-muted-foreground">
            views.
          </span>
          <Input
            id="view-name"
            aria-label="View name"
            value={name}
            disabled={mode === "edit" || busy !== null}
            placeholder="ok_pages"
            autoComplete="off"
            spellCheck={false}
            aria-invalid={Boolean(nameError)}
            onChange={(event) => {
              setName(event.target.value);
              setError(null);
            }}
            className="rounded-l-none font-mono text-xs"
          />
        </div>
        <p className="text-[11px] text-muted-foreground">
          {mode === "edit"
            ? `Editing views.${trimmedName}.`
            : nameError ?? "Lowercase letters, digits and underscores, starting with a letter (up to 64 characters)."}
        </p>
      </div>

      <div className="space-y-1.5">
        <Label htmlFor="view-description">Description (Markdown)</Label>
        <textarea
          id="view-description"
          aria-label="Description (Markdown)"
          rows={4}
          value={description}
          disabled={busy !== null}
          placeholder="Explain what this view returns, its assumptions and example queries…"
          onChange={(event) => setDescription(event.target.value)}
          className="w-full rounded-[var(--control-radius)] border border-input bg-transparent px-2.5 py-2 text-xs leading-relaxed shadow-xs transition-[color,box-shadow] outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:opacity-50 dark:bg-input/30"
        />
      </div>

      <div className="space-y-1.5">
        <div className="flex items-center justify-between gap-2">
          <Label htmlFor="view-sql">SQL definition</Label>
          <Button
            type="button"
            variant="outline"
            size="xs"
            disabled={busy !== null || !trimmedSql}
            onClick={() => void runValidate()}
          >
            <Sparkles className="size-3.5" />
            {busy === "validate" ? "Validating…" : "Validate"}
          </Button>
        </div>
        <textarea
          id="view-sql"
          aria-label="SQL definition"
          rows={7}
          value={sql}
          disabled={busy !== null}
          spellCheck={false}
          placeholder={"SELECT site, url, title\nFROM pages\nWHERE status = 200"}
          onChange={(event) => {
            setSql(event.target.value);
            setError(null);
          }}
          onKeyDown={(event) => {
            if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
              event.preventDefault();
              void runValidate();
            }
          }}
          className="w-full rounded-[var(--control-radius)] border border-input bg-panel px-3 py-2 font-mono text-xs leading-relaxed shadow-xs transition-[color,box-shadow] outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:opacity-50"
        />
        <p className="text-[11px] text-muted-foreground">
          Plain SQL view — runs live over the corpus, stores no extra rows. Validate to infer columns and document each one.
        </p>
      </div>

      {error && (
        <div role="alert" className="flex items-start gap-2 rounded-lg border border-destructive/40 bg-destructive/8 px-3 py-2 text-xs text-destructive-foreground">
          <AlertTriangle className="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />
          <p className="min-w-0 font-mono wrap-anywhere whitespace-pre-wrap select-text">{error}</p>
        </div>
      )}

      {isValidatedCurrent && !error && (
        <div role="status" className="flex items-center gap-2 rounded-lg border border-success/40 bg-success/10 px-3 py-2 text-xs text-foreground">
          <CheckCircle2 className="size-3.5 shrink-0 text-success" aria-hidden="true" />
          <span>SQL is valid. {inferredColumns.length} {inferredColumns.length === 1 ? "column" : "columns"} inferred.</span>
        </div>
      )}

      {(uses.length > 0 || usedBy.length > 0) && (
        <div className="flex flex-wrap gap-4 rounded-lg border bg-panel/60 px-3 py-2 text-xs">
          {uses.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-muted-foreground">Uses:</span>
              {uses.map((dep) => (
                <span key={dep} className="rounded bg-accent px-1.5 py-0.5 font-mono text-[11px]">
                  views.{stripViewSchema(dep)}
                </span>
              ))}
            </div>
          )}
          {usedBy.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-muted-foreground">Used by:</span>
              {usedBy.map((dep) => (
                <span key={dep} className="rounded bg-accent px-1.5 py-0.5 font-mono text-[11px]">
                  views.{stripViewSchema(dep)}
                </span>
              ))}
            </div>
          )}
        </div>
      )}

      {inferredColumns.length > 0 && (
        <div className="space-y-2">
          <h3 className="text-xs font-medium text-foreground">Columns</h3>
          <div className="overflow-hidden rounded-lg border">
            <table className="w-full border-collapse text-xs">
              <thead>
                <tr className="border-b bg-panel text-left text-[11px] font-medium text-muted-foreground">
                  <th className="px-3 py-1.5">Column</th>
                  <th className="px-3 py-1.5">Type</th>
                  <th className="px-3 py-1.5">Description</th>
                </tr>
              </thead>
              <tbody>
                {inferredColumns.map((column) => (
                  <tr key={column.name} className="border-b last:border-b-0">
                    <td className="px-3 py-1.5 font-mono text-foreground">{column.name}</td>
                    <td className="px-3 py-1.5 text-muted-foreground" title={column.data_type}>
                      {formatDataType(column.data_type)}
                    </td>
                    <td className="px-3 py-1.5">
                      <Input
                        aria-label={`Description for ${column.name}`}
                        value={columnDescriptions[column.name] ?? ""}
                        disabled={busy !== null}
                        placeholder="Optional short description"
                        onChange={(event) => {
                          const value = event.target.value;
                          setColumnDescriptions((current) => ({ ...current, [column.name]: value }));
                        }}
                        className="h-7 text-xs"
                      />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      <div className="flex items-center justify-end gap-2 pt-1">
        <Button type="button" variant="outline" size="sm" disabled={busy !== null} onClick={onCancel}>
          Cancel
        </Button>
        <Button type="submit" size="sm" disabled={busy !== null || !trimmedName || !trimmedSql || Boolean(nameError)}>
          {busy === "save" ? "Saving…" : "Save view"}
        </Button>
      </div>
    </form>
  );
}
