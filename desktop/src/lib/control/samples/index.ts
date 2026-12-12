import type { CrawlRequest, OwnPeer, Removal } from "../types";

export const sampleMemberId = "member-4be2…91c0";

export const sampleCrawls: CrawlRequest[] = [
  {
    id: "crawl-1",
    pattern: "*.example.org/*",
    site: "example.org",
    limit: null,
    state: "paused",
    captured: 1140,
    pending: 2900,
    reason: "The network is short of storage",
    requestedAt: "2026-12-08 09:12",
  },
  {
    id: "crawl-2",
    pattern: "en.wikipedia.org/wiki/Category:*",
    site: "wikipedia.org",
    limit: 30000,
    state: "waiting",
    captured: 0,
    pending: 0,
    reason: "The network is short of storage",
    requestedAt: "2026-12-08 09:14",
  },
  {
    id: "crawl-3",
    pattern: "tiny-blog.example/*",
    site: "tiny-blog.example",
    limit: null,
    state: "crawling",
    captured: 212,
    pending: 40,
    reason: null,
    requestedAt: "2026-12-09 17:40",
  },
];

export const sampleOwnPeers: OwnPeer[] = [
  {
    peerId: "7f3a9b21e4c05d8a6f12b3c47e9d0a51f6b28c3d94e1a7f05c6d2b8e3a91fc21e",
    thisMachine: true,
    online: true,
    open: true,
    storageOffered: "200 GB",
    doing: "Crawling 3 sites",
  },
  {
    peerId: "c7d04a1e9b3f62d85c0e7a4b19f3d6c28e5a0b7d41c96e2f3a8b5d0c7e1f4e18",
    thisMachine: false,
    online: true,
    open: false,
    storageOffered: "1.0 TB",
    doing: "Crawling 1 site",
  },
];

export const sampleRemovals: Removal[] = [
  {
    id: "removal-1",
    target: "https://forum.example.net/thread/9912",
    targetKind: "page",
    removedBy: "member-c3f0…5d21",
    removedAt: "2026-12-08 10:02",
    note: "A private person's home address",
  },
];
