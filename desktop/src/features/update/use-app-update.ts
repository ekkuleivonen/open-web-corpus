import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { control, type AppUpdateStatus, type PeerStatus, type Scope } from "@/lib/control";
import { newerFleetVersion } from "@/features/update/fleet-version";

const APP_UPDATE_EVENT = "owc:app-update";
const FLEET_POLL_MS = 30_000;

let currentUpdate: AppUpdateStatus | undefined;
const listeners = new Set<() => void>();
let startedInitialCheck = false;
let listening = false;

function getUpdate() {
  return currentUpdate;
}

function setUpdate(next: AppUpdateStatus | undefined) {
  currentUpdate = next;
  for (const listener of listeners) listener();
}

function subscribeUpdate(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function hasTauriUpdater() {
  return (
    typeof window !== "undefined" &&
    typeof control.appUpdateStatus === "function" &&
    typeof control.checkAppUpdate === "function"
  );
}

function startListener() {
  if (listening || !hasTauriUpdater()) return;
  listening = true;
  void Promise.resolve()
    .then(() =>
      listen<AppUpdateStatus>(APP_UPDATE_EVENT, (event) => {
        setUpdate(event.payload);
      }),
    )
    .catch(() => {
      listening = false;
    });
}

export function useAppUpdate() {
  const data = useSyncExternalStore(subscribeUpdate, getUpdate, getUpdate);
  const [applyError, setApplyError] = useState<string | null>(null);
  const [isApplying, setIsApplying] = useState(false);

  useEffect(() => {
    if (!hasTauriUpdater()) return;
    startListener();
    if (!startedInitialCheck) {
      startedInitialCheck = true;
      void control
        .appUpdateStatus()
        .then((initial) => {
          if (initial) setUpdate(initial);
          return control.checkAppUpdate(false);
        })
        .then((checked) => {
          if (checked) setUpdate(checked);
        })
        .catch(() => {});
    }
  }, []);

  return {
    data,
    checkNow: () => {
      if (!hasTauriUpdater() || isApplying) return;
      setApplyError(null);
      void control
        .checkAppUpdate(true)
        .then((checked) => {
          if (checked) setUpdate(checked);
        })
        .catch(() => {});
    },
    applyUpdate: () => {
      if (typeof control.applyAppUpdate !== "function" || isApplying) return;
      setApplyError(null);
      setIsApplying(true);
      void control
        .applyAppUpdate()
        .catch((error) => {
          setApplyError(String(error));
        })
        .finally(() => {
          setIsApplying(false);
        });
    },
    applyError,
    isApplying,
  };
}

export function useFleetUpdateWatcher(peer: PeerStatus | null | undefined, scope: Scope | null) {
  const stagedVersions = useRef<Set<string>>(new Set());
  const { data: appUpdate } = useAppUpdate();
  const currentVersion = appUpdate?.currentVersion;

  useEffect(() => {
    if (
      !scope ||
      !peer ||
      !currentVersion ||
      !hasTauriUpdater() ||
      typeof control.reports !== "function" ||
      typeof control.stageFleetUpdate !== "function"
    ) {
      return;
    }
    let cancelled = false;
    const poll = () => {
      void control
        .reports(scope)
        .then((view) => {
          if (cancelled) return;
          const target = newerFleetVersion(currentVersion, peer, view.reports);
          if (!target || stagedVersions.current.has(target)) return;
          stagedVersions.current.add(target);
          return control.stageFleetUpdate(target).then((next) => {
            if (!cancelled && next) setUpdate(next);
          });
        })
        .catch(() => {});
    };
    poll();
    const timer = setInterval(poll, FLEET_POLL_MS);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [scope?.generation, scope?.networkId, peer?.peerId, peer?.fleetId, currentVersion]);
}
