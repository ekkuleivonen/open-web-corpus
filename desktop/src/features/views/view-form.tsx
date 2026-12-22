import { AlertTriangle, CheckCircle2, Play } from "lucide-react";
import { type FormEvent, useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useTables } from "@/features/query/queries";
import { SqlField } from "@/features/query/sql-code";
import { useSaveView, useViews } from "@/features/views/queries";
import { isAlreadyExistsViewError, stripViewSchema, validateViewName } from "@/features/views/view-helpers";
import type { Scope, TableInfo, ViewColumn, ViewInfo } from "@/lib/control";
import { formatDataType } from "@/lib/sql";

const NO_TABLES: TableInfo[] = [];
const NO_VIEWS: ViewInfo[] = [];

export type ViewFormProps = {
  scope: Scope;
  mode: "create" | "edit";
  initialName?: string;
  initialSql?: string;
  initialDescription?: string;
  initialColumns?: ViewColumn[];
  initialUses?: string[];
  initialUsedBy?: string[];
  initialError?: string | null;
  stickyFooter?: boolean;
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
  initialError = null,
  stickyFooter = false,
  onSaved,
  onCancel,
}: ViewFormProps) {
  const saveView = useSaveView(scope);
  const tablesQuery = useTables();
  const viewsQuery = useViews(scope);
  const tables = tablesQuery.data ?? NO_TABLES;
  const views = viewsQuery.data ?? NO_VIEWS;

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
  const [confirmReplace, setConfirmReplace] = useState(false);
  const [serverConflictName, setServerConflictName] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<"validate" | "save" | null>(null);

  const trimmedName = stripViewSchema(name);
  const trimmedSql = sql.trim();
  const nameError = name.length > 0 ? validateViewName(trimmedName) : null;
  const isValidatedCurrent =
    validatedSnapshot !== null &&
    validatedSnapshot.name === trimmedName &&
    validatedSnapshot.sql === trimmedSql;

  const existingNames = useMemo(() => new Set(views.map((view) => view.name)), [views]);
  const nameExists =
    mode === "create" &&
    trimmedName.length > 0 &&
    !nameError &&
    (existingNames.has(trimmedName) || serverConflictName === trimmedName);

  function collectColumnDescriptions(columns: ViewColumn[]): Record<string, string> {
    if (columns.length === 0) return {};
    const out: Record<string, string> = {};
    const allowed = new Set(columns.map((column) => column.name));
    for (const [colName, raw] of Object.entries(columnDescriptions)) {
      const text = raw.trim();
      if (!text || !allowed.has(colName)) continue;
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
        column_descriptions: {},
        dry_run: true,
        create_only: false,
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
    if (nameExists && !confirmReplace) {
      return;
    }
    setError(null);
    setBusy("save");
    const activeColumns =
      isValidatedCurrent || (mode === "edit" && !initialError && trimmedSql === initialSql.trim())
        ? inferredColumns
        : [];
    try {
      const saved = await saveView.mutateAsync({
        name: trimmedName,
        sql: trimmedSql,
        description: description.trim(),
        column_descriptions: collectColumnDescriptions(activeColumns),
        dry_run: false,
        create_only: mode === "create" ? !confirmReplace : false,
      });
      onSaved(saved);
    } catch (caught: unknown) {
      const message = caught instanceof Error ? caught.message : String(caught);
      if (mode === "create" && isAlreadyExistsViewError(message)) {
        setServerConflictName(trimmedName);
        setConfirmReplace(false);
        setError(null);
      } else {
        setError(message);
      }
    } finally {
      setBusy(null);
    }
  }

  const fields = (
    <>
      <div className="space-y-1.5">
        <Label htmlFor="view-name" className="type-label">
          Name
        </Label>
        <div className="flex items-center">
          <span className="type-telemetry flex h-8 items-center rounded-l-[var(--control-radius)] border border-r-0 border-input bg-muted/50 px-2.5 text-xs text-muted-foreground">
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
              setConfirmReplace(false);
              setServerConflictName(null);
              setError(null);
            }}
            className="type-telemetry rounded-l-none text-xs"
          />
        </div>
        {nameError && (
          <p role="alert" className="text-[11px] text-destructive-foreground">
            {nameError}
          </p>
        )}
        {nameExists && (
          <div
            role="alert"
            className="space-y-2 rounded-lg border border-warning/40 bg-warning/8 px-3 py-2 text-xs text-foreground"
          >
            <p className="text-warning-foreground">
              <span className="type-telemetry font-medium">views.{trimmedName}</span> already exists — saving will
              replace its SQL and documentation.
            </p>
            <label className="flex items-center gap-2 text-xs text-foreground">
              <input
                type="checkbox"
                checked={confirmReplace}
                disabled={busy !== null}
                onChange={(event) => setConfirmReplace(event.target.checked)}
              />
              <span>Replace existing view</span>
            </label>
          </div>
        )}
      </div>

      <div className="space-y-1.5">
        <Label htmlFor="view-description" className="type-label">
          Description
        </Label>
        <textarea
          id="view-description"
          aria-label="Description (Markdown)"
          rows={3}
          value={description}
          disabled={busy !== null}
          placeholder="Optional Markdown notes or example queries…"
          onChange={(event) => setDescription(event.target.value)}
          className="w-full rounded-[var(--control-radius)] border border-input bg-transparent px-2.5 py-2 text-xs leading-relaxed shadow-xs transition-[color,box-shadow] outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:opacity-50 dark:bg-input/30"
        />
      </div>

      <div className="space-y-1.5">
        <div className="flex items-center justify-between gap-2">
          <Label htmlFor="view-sql" className="type-label">
            SQL
          </Label>
          <Button
            type="button"
            variant="outline"
            size="xs"
            disabled={busy !== null || !trimmedSql}
            onClick={() => void runValidate()}
          >
            <Play className="size-3" />
            {busy === "validate" ? "Validating…" : "Validate"}
          </Button>
        </div>
        <SqlField
          id="view-sql"
          label="SQL definition"
          value={sql}
          disabled={busy !== null}
          tables={tables}
          views={views}
          placeholder={"SELECT site, url, observed_at\nFROM pages\nLIMIT 100"}
          onChange={(next) => {
            setSql(next);
            setError(null);
          }}
          onSubmit={() => void runValidate()}
        />
      </div>

      {error && (
        <div
          role="alert"
          className="flex items-start gap-2 rounded-lg border border-destructive/35 bg-destructive/5 px-3 py-2 text-xs text-destructive-foreground"
        >
          <AlertTriangle className="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />
          <p className="min-w-0 font-mono wrap-anywhere whitespace-pre-wrap select-text">{error}</p>
        </div>
      )}

      {isValidatedCurrent && !error && (
        <div
          role="status"
          className="flex items-center gap-2 rounded-lg border border-success/35 bg-success/8 px-3 py-2 text-xs text-foreground"
        >
          <CheckCircle2 className="size-3.5 shrink-0 text-success-foreground" aria-hidden="true" />
          <span>
            SQL is valid. {inferredColumns.length} {inferredColumns.length === 1 ? "column" : "columns"} inferred.
          </span>
        </div>
      )}

      {(uses.length > 0 || usedBy.length > 0) && (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 text-xs">
          {uses.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="type-label">Uses</span>
              {uses.map((dep) => (
                <span key={dep} className="type-tag text-foreground">
                  views.{stripViewSchema(dep)}
                </span>
              ))}
            </div>
          )}
          {usedBy.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="type-label">Used by</span>
              {usedBy.map((dep) => (
                <span key={dep} className="type-tag text-foreground">
                  views.{stripViewSchema(dep)}
                </span>
              ))}
            </div>
          )}
        </div>
      )}

      {inferredColumns.length > 0 && (
        <div className="space-y-2">
          <h3 className="type-label">Columns</h3>
          <table className="w-full border-collapse text-xs">
            <thead>
              <tr className="font-mono text-[10px] tracking-[0.07em] uppercase text-muted-foreground">
                <th className="pb-1.5 pr-3 text-left font-medium">Column</th>
                <th className="pb-1.5 pr-3 text-left font-medium">Type</th>
                <th className="pb-1.5 text-left font-medium">Description</th>
              </tr>
            </thead>
            <tbody>
              {inferredColumns.map((column) => (
                <tr key={column.name} className="border-t">
                  <td className="type-telemetry py-1.5 pr-3 text-foreground">{column.name}</td>
                  <td className="type-telemetry py-1.5 pr-3 text-[11.5px] text-muted-foreground" title={column.data_type}>
                    {formatDataType(column.data_type)}
                  </td>
                  <td className="py-1.5">
                    <Input
                      aria-label={`Description for ${column.name}`}
                      value={columnDescriptions[column.name] ?? ""}
                      disabled={busy !== null}
                      placeholder="Optional description"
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
      )}
    </>
  );

  const actions = (
    <>
      <Button type="button" variant="outline" size="sm" disabled={busy !== null} onClick={onCancel}>
        Cancel
      </Button>
      <Button
        type="submit"
        size="sm"
        disabled={busy !== null || !trimmedName || !trimmedSql || Boolean(nameError) || (nameExists && !confirmReplace)}
      >
        {busy === "save" ? "Saving…" : nameExists ? "Replace view" : "Save view"}
      </Button>
    </>
  );

  if (stickyFooter) {
    return (
      <form className="flex min-h-0 flex-1 flex-col" onSubmit={(event) => void handleSubmit(event)}>
        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4">{fields}</div>
        <div className="flex shrink-0 items-center justify-end gap-2 border-t bg-popover px-5 py-3">{actions}</div>
      </form>
    );
  }

  return (
    <form className="space-y-4" onSubmit={(event) => void handleSubmit(event)}>
      {fields}
      <div className="flex items-center justify-end gap-2 border-t pt-4">{actions}</div>
    </form>
  );
}
