import { ArrowDownToLine, RefreshCw } from "lucide-react";
import { StateDot } from "@/components/state-dot";
import type { AppUpdateStatus } from "@/lib/control";
import { useAppUpdate } from "@/features/update/use-app-update";

type ViewProps = {
  update: AppUpdateStatus | undefined;
  peerVersion?: string | null;
  applyError?: string | null;
  isApplying?: boolean;
  onCheck: () => void;
  onApply: () => void;
};

export function UpdatePillView({
  update,
  peerVersion,
  applyError,
  isApplying,
  onCheck,
  onApply,
}: ViewProps) {
  if (!update) return null;

  const mismatch = Boolean(peerVersion && peerVersion !== update.currentVersion);
  const error = applyError ?? update.error;
  const busy = isApplying || update.state === "applying" || update.state === "staging" || update.state === "checking";

  return (
    <span className="flex shrink-0 items-center gap-2 whitespace-nowrap">
      <button
        type="button"
        onClick={onCheck}
        disabled={busy}
        title={
          mismatch
            ? `App v${update.currentVersion} · connected peer v${peerVersion}. Click to check for updates.`
            : update.state === "upToDate"
              ? `OWC v${update.currentVersion} is up to date. Click to check again.`
              : `OWC v${update.currentVersion}. Click to check for updates.`
        }
        className="flex shrink-0 cursor-default items-center gap-1 font-mono text-[11px] text-muted-foreground hover:text-foreground disabled:opacity-60"
      >
        <span>v{update.currentVersion}</span>
        {mismatch && <span className="text-warning-foreground">· peer v{peerVersion}</span>}
      </button>

      {update.state === "checking" && (
        <span className="flex items-center gap-1 text-muted-foreground" role="status">
          <RefreshCw className="size-3 animate-spin" />
          Checking…
        </span>
      )}

      {update.state === "staging" && update.latestVersion && (
        <span className="flex items-center gap-1 text-muted-foreground" role="status">
          <RefreshCw className="size-3 animate-spin" />
          Preparing {update.latestVersion}…
        </span>
      )}

      {(update.state === "applying" || isApplying) && update.latestVersion && (
        <span className="flex items-center gap-1 text-foreground" role="status">
          <RefreshCw className="size-3 animate-spin" />
          Updating to {update.latestVersion}…
        </span>
      )}

      {update.state === "readyToRestart" && update.latestVersion && !isApplying && (
        <button
          type="button"
          onClick={onApply}
          title={
            update.triggeredByFleet
              ? `Your other computers moved to v${update.latestVersion}. Click to restart and finish updating.`
              : `v${update.latestVersion} is ready. Click to restart and finish updating.`
          }
          className="flex shrink-0 items-center gap-1 rounded bg-primary px-1.5 py-0.5 text-[11px] font-medium text-primary-foreground hover:opacity-90"
        >
          <ArrowDownToLine className="size-3" />
          Restart to update to {update.latestVersion}
        </button>
      )}

      {update.state === "available" && update.latestVersion && !isApplying && (
        update.canSelfUpdate ? (
          <button
            type="button"
            onClick={onApply}
            title={`Download, verify and install OWC v${update.latestVersion}`}
            className="flex shrink-0 items-center gap-1 rounded bg-primary px-1.5 py-0.5 text-[11px] font-medium text-primary-foreground hover:opacity-90"
          >
            <ArrowDownToLine className="size-3" />
            Update to {update.latestVersion}
          </button>
        ) : (
          <span
            title={update.blockReason ?? `OWC v${update.latestVersion} is available.`}
            className="flex shrink-0 items-center gap-1 text-muted-foreground"
          >
            <StateDot tone="info" />
            v{update.latestVersion} available
          </span>
        )
      )}

      {update.state === "error" && error && !isApplying && (
        <button
          type="button"
          onClick={onCheck}
          title={error}
          className="flex shrink-0 items-center gap-1 text-destructive-foreground hover:underline"
        >
          <StateDot tone="error" />
          Update check failed
        </button>
      )}
    </span>
  );
}

export function UpdatePill({ peerVersion }: { peerVersion?: string | null }) {
  const { data, checkNow, applyUpdate, applyError, isApplying } = useAppUpdate();
  return (
    <UpdatePillView
      update={data}
      peerVersion={peerVersion}
      applyError={applyError}
      isApplying={isApplying}
      onCheck={checkNow}
      onApply={applyUpdate}
    />
  );
}
