import argparse
import os
import random
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PROGRAM = ROOT / "target" / "release" / ("owc-ranking.exe" if os.name == "nt" else "owc-ranking")
STORAGE_GIB = (100, 250, 500, 1000, 2000, 8000)
HOW_COMMON = (0.25, 0.30, 0.20, 0.15, 0.08, 0.02)
HOLDERS = 3


def holders(board, sites):
    lines = [f"peer {peer} {storage}" for peer, storage in board.items()]
    lines += [f"key {site}" for site in sites]
    lines.append(f"take {HOLDERS}")
    done = subprocess.run(
        [PROGRAM], input="\n".join(lines) + "\n", capture_output=True, text=True, check=True
    )
    printed = done.stdout.splitlines()
    nanoseconds = int(printed[0].split()[1])
    chosen = {}
    for line in printed[1:]:
        site, _, peers = line.partition("\t")
        chosen[site] = tuple(peers.split())
    return chosen, nanoseconds


def arrivals(before, after):
    return sum(len(set(after[site]) - set(before[site])) for site in after)


def moved(before, after):
    copies = sum(len(peers) for peers in after.values())
    if not copies:
        return "nobody is left to hold them"
    arrived = arrivals(before, after)
    return f"{arrived / copies:.2%} of copies move"


def share(board, peers):
    return sum(board[peer] for peer in peers) / sum(board.values())


def most_loaded(board, chosen):
    held = dict.fromkeys(board, 0)
    copies = 0
    for peers in chosen.values():
        for peer in peers:
            held[peer] += 1
            copies += 1
    total = sum(board.values())
    return max(held[peer] / (copies * board[peer] / total) for peer in board)


def filling(board, sites):
    print("  copies moved: filling, halving one offer, joining, leaving")
    first = next(iter(board))
    for rule in ("additional", "stored + additional", "sum in 32 GiB steps", "capacity capped by offer"):
        def weight(capacity, limit, stored):
            additional = min((capacity - stored) // 2, limit - stored)
            if rule == "additional":
                return additional
            if rule == "stored + additional":
                return stored + additional
            if rule == "sum in 32 GiB steps":
                return (stored + additional) // 32 * 32
            return min(capacity // 2, limit)

        previous = None
        moves = 0
        for step in range(11):
            weights = {}
            for i, (peer, offer) in enumerate(board.items()):
                capacity = offer * (4 if i % 2 else 2)
                stored = offer * step * (i % 8 + 1) // 100
                weights[peer] = weight(capacity, offer if i % 2 else capacity, stored)
            current, _ = holders(weights, sites)
            if previous is not None:
                moves += arrivals(previous, current)
            previous = current
        weights[first] = weight(board[first] * 2, board[first] // 2, board[first] // 10)
        changed, _ = holders(weights, sites)
        weights["peer-new"] = weight(1000, 1000, 0)
        joined, _ = holders(weights, sites)
        del weights[first]
        left, _ = holders(weights, sites)
        print(f"  {rule:26} {moves}, {arrivals(current, changed)}, "
              f"{arrivals(changed, joined)}, {arrivals(joined, left)}")


def simulate(peer_count, site_count, seed, fill=False):
    draw = random.Random(seed)
    board = {
        f"peer-{index:05}": draw.choices(STORAGE_GIB, HOW_COMMON)[0] for index in range(peer_count)
    }
    sites = [f"site-{index:06}.test" for index in range(site_count)]
    if fill:
        filling(board, sites)
    before, nanoseconds = holders(board, sites)
    wanted = min(HOLDERS, peer_count)
    print(f"{peer_count} peers, {site_count} sites, {wanted} holders each")
    short = sum(1 for peers in before.values() if len(set(peers)) != wanted)
    print(f"  sites with too few holders        {short}")
    print(f"  one ranking takes                 {nanoseconds / 1_000_000:.3f} ms")
    print(f"  most loaded peer                  {most_loaded(board, before):.2f} times its share")

    joined = dict(board)
    joined["peer-new"] = 500
    after, _ = holders(joined, sites)
    print(
        f"  a peer joins                      {moved(before, after)},"
        f" its share of storage is {share(joined, ['peer-new']):.2%}"
    )

    leaver = draw.choice(sorted(board))
    left = {peer: storage for peer, storage in board.items() if peer != leaver}
    after, _ = holders(left, sites)
    print(
        f"  a peer leaves                     {moved(before, after)},"
        f" its share of storage was {share(board, [leaver]):.2%}"
    )

    growers = draw.sample(sorted(board), max(1, peer_count // 100))
    grown = dict(board)
    for peer in growers:
        grown[peer] *= 2
    after, _ = holders(grown, sites)
    print(
        f"  {len(growers)} of them double their storage    {moved(before, after)},"
        f" their share of storage grows by {share(grown, growers) - share(board, growers):.2%}"
    )
    print()


def main():
    parser = argparse.ArgumentParser(
        description="Show how the ranking spreads sites over peers and how much moves when peers change."
    )
    parser.add_argument("--peers", type=int, nargs="+", default=[1, 4, 10, 100, 1000])
    parser.add_argument("--sites", type=int, default=5000)
    parser.add_argument("--seed", type=int, default=7)
    parser.add_argument("--fill", action="store_true")
    arguments = parser.parse_args()
    for peer_count in arguments.peers:
        simulate(peer_count, arguments.sites, arguments.seed, arguments.fill)


if __name__ == "__main__":
    main()
