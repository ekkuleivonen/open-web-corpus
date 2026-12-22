import { type KeyboardEvent, type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

type PersistedTimelineScroll = {
  scrollTop: number;
  following: boolean;
};

const persistedScrollByTab = new Map<string, PersistedTimelineScroll>();

export function clearTimelineScrollMemory(tabId?: string) {
  if (tabId) {
    persistedScrollByTab.delete(tabId);
  } else {
    persistedScrollByTab.clear();
  }
}

export type UseTimelineFollowOptions = {
  tabId: string;
  active: boolean;
  scrollRef: RefObject<HTMLDivElement | null>;
  contentRef: RefObject<HTMLDivElement | null>;
  turnExpandedPastAnchor: boolean;
  itemCount: number;
};

export type UseTimelineFollowResult = {
  following: boolean;
  showJumpToLatest: boolean;
  anchoredUserId: string | null;
  anchorSpacerMinHeight: number;
  releaseFollow: () => void;
  jumpToLatest: (behavior?: ScrollBehavior) => void;
  anchorToTurn: (userItemId: string) => void;
  scrollToElement: (element: HTMLElement, block?: ScrollLogicalPosition) => void;
  handleComposerNavigationKey: (event: KeyboardEvent<HTMLTextAreaElement>) => boolean;
  holdProgrammaticScroll: (action: () => void) => void;
};

const BOTTOM_THRESHOLD_PX = 24;
const JUMP_PILL_DEBOUNCE_MS = 150;

export function useTimelineFollow({
  tabId,
  active,
  scrollRef,
  contentRef,
  turnExpandedPastAnchor,
  itemCount,
}: UseTimelineFollowOptions): UseTimelineFollowResult {
  const initialSaved = persistedScrollByTab.get(tabId);
  const [following, setFollowingState] = useState<boolean>(initialSaved ? initialSaved.following : true);
  const [showJumpToLatest, setShowJumpToLatest] = useState<boolean>(false);
  const [anchoredUserId, setAnchoredUserId] = useState<string | null>(null);
  const [anchorSpacerMinHeight, setAnchorSpacerMinHeight] = useState<number>(0);

  const followingRef = useRef<boolean>(following);
  const anchoredUserIdRef = useRef<string | null>(anchoredUserId);
  const programmaticDepthRef = useRef<number>(0);
  const lastScrollTopRef = useRef<number>(initialSaved?.scrollTop ?? 0);
  const touchStartYRef = useRef<number | null>(null);
  const prevTabIdRef = useRef<string>(tabId);
  const prevActiveRef = useRef<boolean>(active);

  followingRef.current = following;
  anchoredUserIdRef.current = anchoredUserId;

  const setFollowing = useCallback(
    (next: boolean) => {
      followingRef.current = next;
      setFollowingState(next);
      const scrollEl = scrollRef.current;
      const currentTop = scrollEl ? scrollEl.scrollTop : lastScrollTopRef.current;
      persistedScrollByTab.set(tabId, { scrollTop: currentTop, following: next });
    },
    [scrollRef, tabId],
  );

  const holdProgrammaticScroll = useCallback((action: () => void) => {
    programmaticDepthRef.current += 1;
    try {
      action();
    } finally {
      if (typeof requestAnimationFrame === "function") {
        requestAnimationFrame(() => {
          programmaticDepthRef.current = Math.max(0, programmaticDepthRef.current - 1);
        });
      } else {
        programmaticDepthRef.current = Math.max(0, programmaticDepthRef.current - 1);
      }
    }
  }, []);

  const releaseFollow = useCallback(() => {
    setAnchoredUserId(null);
    setAnchorSpacerMinHeight(0);
    if (followingRef.current) {
      setFollowing(false);
    }
  }, [setFollowing]);

  const scrollToBottom = useCallback(
    (behavior: ScrollBehavior = "auto") => {
      const el = scrollRef.current;
      if (!el) return;
      holdProgrammaticScroll(() => {
        if (behavior === "smooth" && typeof el.scrollTo === "function") {
          el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
        } else {
          el.scrollTop = el.scrollHeight;
        }
        lastScrollTopRef.current = el.scrollTop;
        persistedScrollByTab.set(tabId, { scrollTop: el.scrollTop, following: true });
      });
    },
    [holdProgrammaticScroll, scrollRef, tabId],
  );

  const jumpToLatest = useCallback(
    (behavior: ScrollBehavior = "smooth") => {
      setAnchoredUserId(null);
      setAnchorSpacerMinHeight(0);
      setFollowing(true);
      scrollToBottom(behavior);
    },
    [scrollToBottom, setFollowing],
  );

  const anchorToTurn = useCallback(
    (userItemId: string) => {
      const el = scrollRef.current;
      const viewportHeight = el && el.clientHeight > 0 ? el.clientHeight : 520;
      const spacer = Math.max(240, Math.round(viewportHeight * 0.65));
      setFollowing(true);
      setAnchoredUserId(userItemId);
      setAnchorSpacerMinHeight(spacer);
    },
    [scrollRef, setFollowing],
  );

  const scrollToElement = useCallback(
    (element: HTMLElement, block: ScrollLogicalPosition = "start") => {
      releaseFollow();
      holdProgrammaticScroll(() => {
        element.scrollIntoView?.({ behavior: "smooth", block });
      });
    },
    [holdProgrammaticScroll, releaseFollow],
  );

  useEffect(() => {
    if (following) {
      setShowJumpToLatest(false);
      return;
    }
    const timer = window.setTimeout(() => {
      setShowJumpToLatest(true);
    }, JUMP_PILL_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [following]);

  useEffect(() => {
    const tabChanged = prevTabIdRef.current !== tabId;
    const becameActive = !prevActiveRef.current && active;
    const becameInactive = prevActiveRef.current && !active;

    if (becameInactive) {
      const el = scrollRef.current;
      const savedTop = el && el.clientHeight > 0 ? el.scrollTop : lastScrollTopRef.current;
      persistedScrollByTab.set(prevTabIdRef.current, {
        scrollTop: savedTop,
        following: followingRef.current,
      });
    }

    prevTabIdRef.current = tabId;
    prevActiveRef.current = active;

    if (!active) return;

    if (tabChanged || becameActive) {
      const saved = persistedScrollByTab.get(tabId);
      if (saved) {
        followingRef.current = saved.following;
        setFollowingState(saved.following);
        const el = scrollRef.current;
        if (el) {
          holdProgrammaticScroll(() => {
            el.scrollTop = saved.scrollTop;
            lastScrollTopRef.current = el.scrollTop;
          });
        }
      } else {
        followingRef.current = true;
        setFollowingState(true);
        if (itemCount > 0) {
          scrollToBottom("auto");
        }
      }
    }
  }, [active, tabId, itemCount, holdProgrammaticScroll, scrollRef, scrollToBottom]);

  useLayoutEffect(() => {
    if (!active || !anchoredUserId) return;
    const scrollEl = scrollRef.current;
    const userEl = document.getElementById(anchoredUserId);
    if (!scrollEl || !userEl) return;
    holdProgrammaticScroll(() => {
      const targetTop = Math.max(0, userEl.offsetTop - 16);
      scrollEl.scrollTop = targetTop;
      lastScrollTopRef.current = scrollEl.scrollTop;
      persistedScrollByTab.set(tabId, { scrollTop: scrollEl.scrollTop, following: followingRef.current });
    });
  }, [active, anchoredUserId, anchorSpacerMinHeight, holdProgrammaticScroll, scrollRef, tabId]);

  useEffect(() => {
    if (!anchoredUserId) return;
    if (turnExpandedPastAnchor) {
      setAnchoredUserId(null);
      setAnchorSpacerMinHeight(0);
      if (followingRef.current && active) {
        scrollToBottom("auto");
      }
    }
  }, [active, anchoredUserId, scrollToBottom, turnExpandedPastAnchor]);

  useEffect(() => {
    if (!active || !followingRef.current || anchoredUserIdRef.current || itemCount === 0) return;
    scrollToBottom("auto");
  }, [active, itemCount, scrollToBottom]);

  useEffect(() => {
    if (!active) return;
    const el = scrollRef.current;
    if (!el) return;

    function onWheel(event: WheelEvent) {
      if (event.deltaY < 0) {
        releaseFollow();
      }
    }

    function onTouchStart(event: TouchEvent) {
      touchStartYRef.current = event.touches[0]?.clientY ?? null;
    }

    function onTouchMove(event: TouchEvent) {
      const startY = touchStartYRef.current;
      const currentY = event.touches[0]?.clientY;
      if (startY !== null && currentY !== undefined && currentY - startY > 6) {
        releaseFollow();
      }
    }

    function onTouchEnd() {
      touchStartYRef.current = null;
    }

    function onPointerDown(event: PointerEvent) {
      if (!el) return;
      if (el.scrollHeight <= el.clientHeight) return;
      const rect = el.getBoundingClientRect();
      if (rect.width > 0 && event.clientX >= rect.right - 18) {
        releaseFollow();
      }
    }

    function onKeyDown(event: globalThis.KeyboardEvent) {
      if (event.key === "PageUp" || event.key === "Home" || event.key === "ArrowUp") {
        releaseFollow();
      }
    }

    function onScroll() {
      if (!el) return;
      const prevTop = lastScrollTopRef.current;
      const nextTop = el.scrollTop;
      lastScrollTopRef.current = nextTop;

      if (programmaticDepthRef.current > 0) {
        persistedScrollByTab.set(tabId, { scrollTop: nextTop, following: followingRef.current });
        return;
      }

      const distanceFromBottom = el.scrollHeight - el.clientHeight - nextTop;
      if (followingRef.current && nextTop < prevTop - 2 && distanceFromBottom > BOTTOM_THRESHOLD_PX) {
        releaseFollow();
        persistedScrollByTab.set(tabId, { scrollTop: nextTop, following: false });
        return;
      }

      if (!followingRef.current && el.scrollHeight > el.clientHeight && distanceFromBottom <= BOTTOM_THRESHOLD_PX) {
        setAnchoredUserId(null);
        setAnchorSpacerMinHeight(0);
        setFollowing(true);
        persistedScrollByTab.set(tabId, { scrollTop: nextTop, following: true });
        return;
      }

      persistedScrollByTab.set(tabId, { scrollTop: nextTop, following: followingRef.current });
    }

    el.addEventListener("wheel", onWheel, { passive: true });
    el.addEventListener("touchstart", onTouchStart, { passive: true });
    el.addEventListener("touchmove", onTouchMove, { passive: true });
    el.addEventListener("touchend", onTouchEnd, { passive: true });
    el.addEventListener("pointerdown", onPointerDown);
    el.addEventListener("keydown", onKeyDown);
    el.addEventListener("scroll", onScroll, { passive: true });

    return () => {
      el.removeEventListener("wheel", onWheel);
      el.removeEventListener("touchstart", onTouchStart);
      el.removeEventListener("touchmove", onTouchMove);
      el.removeEventListener("touchend", onTouchEnd);
      el.removeEventListener("pointerdown", onPointerDown);
      el.removeEventListener("keydown", onKeyDown);
      el.removeEventListener("scroll", onScroll);
    };
  }, [active, releaseFollow, scrollRef, setFollowing, tabId]);

  useEffect(() => {
    if (!active || typeof ResizeObserver === "undefined") return;
    const contentEl = contentRef.current;
    if (!contentEl) return;

    const observer = new ResizeObserver(() => {
      if (!followingRef.current) return;
      const scrollEl = scrollRef.current;
      if (!scrollEl) return;

      if (anchoredUserIdRef.current) {
        const userEl = document.getElementById(anchoredUserIdRef.current);
        if (userEl) {
          const contentBelowUser = contentEl.scrollHeight - userEl.offsetTop - anchorSpacerMinHeight;
          if (scrollEl.clientHeight > 0 && contentBelowUser > scrollEl.clientHeight - 32) {
            setAnchoredUserId(null);
            setAnchorSpacerMinHeight(0);
            scrollToBottom("auto");
          }
        }
        return;
      }

      scrollToBottom("auto");
    });

    observer.observe(contentEl);
    return () => observer.disconnect();
  }, [active, anchorSpacerMinHeight, contentRef, scrollRef, scrollToBottom]);

  const handleComposerNavigationKey = useCallback(
    (event: KeyboardEvent<HTMLTextAreaElement>): boolean => {
      const el = scrollRef.current;
      if (!el) return false;

      if (event.key === "PageUp") {
        const textarea = event.currentTarget;
        if (textarea.scrollHeight > textarea.clientHeight + 2 && textarea.scrollTop > 0) {
          return false;
        }
        event.preventDefault();
        releaseFollow();
        const step = Math.max(120, Math.round((el.clientHeight || 480) * 0.85));
        holdProgrammaticScroll(() => {
          el.scrollTop = Math.max(0, el.scrollTop - step);
          lastScrollTopRef.current = el.scrollTop;
          persistedScrollByTab.set(tabId, { scrollTop: el.scrollTop, following: false });
        });
        return true;
      }

      if (event.key === "PageDown") {
        const textarea = event.currentTarget;
        const maxTextareaScroll = textarea.scrollHeight - textarea.clientHeight;
        if (maxTextareaScroll > 2 && textarea.scrollTop < maxTextareaScroll - 2) {
          return false;
        }
        event.preventDefault();
        const step = Math.max(120, Math.round((el.clientHeight || 480) * 0.85));
        const maxTop = Math.max(0, el.scrollHeight - el.clientHeight);
        const nextTop = Math.min(maxTop, el.scrollTop + step);
        const reachedBottom = maxTop - nextTop <= BOTTOM_THRESHOLD_PX;
        if (reachedBottom) {
          setAnchoredUserId(null);
          setAnchorSpacerMinHeight(0);
          setFollowing(true);
        }
        holdProgrammaticScroll(() => {
          el.scrollTop = nextTop;
          lastScrollTopRef.current = el.scrollTop;
          persistedScrollByTab.set(tabId, { scrollTop: el.scrollTop, following: reachedBottom || followingRef.current });
        });
        return true;
      }

      if (event.key === "Home" && (event.currentTarget.value.length === 0 || event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        releaseFollow();
        holdProgrammaticScroll(() => {
          el.scrollTop = 0;
          lastScrollTopRef.current = 0;
          persistedScrollByTab.set(tabId, { scrollTop: 0, following: false });
        });
        return true;
      }

      if (event.key === "End" && (event.currentTarget.value.length === 0 || event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        jumpToLatest("auto");
        return true;
      }

      return false;
    },
    [holdProgrammaticScroll, jumpToLatest, releaseFollow, scrollRef, setFollowing, tabId],
  );

  return {
    following,
    showJumpToLatest,
    anchoredUserId,
    anchorSpacerMinHeight,
    releaseFollow,
    jumpToLatest,
    anchorToTurn,
    scrollToElement,
    handleComposerNavigationKey,
    holdProgrammaticScroll,
  };
}
