import type { OwnPeer, Removal } from "../types";

export const sampleMemberId = "member-4be2…91c0";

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
