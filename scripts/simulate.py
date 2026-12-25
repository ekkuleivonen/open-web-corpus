import argparse
import os
import random
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PROGRAM = ROOT / "target" / "release" / ("owc-ranking.exe" if os.name == "nt" else "owc-ranking")
STORAGE_GIB = (100, 250, 500, 1000, 2000, 8000)
HOW_COMMON = (0.25, 0.30, 0.20, 0.15, 0.08, 0.02)
HARDWARE = ((1, 2), (2, 4), (4, 8), (8, 16))
FLEET_SIZES = (1, 2, 5)
HOW_COMMON_FLEETS = (0.6, 0.2, 0.2)
FLEET_NETWORKS = {
    "a fleet of 3": [("mine", 500, 4, 8)] * 3,
    "a fleet of 3 and 2 other peers, all equal": [("mine", 500, 4, 8)] * 3
    + [("b", 500, 4, 8), ("c", 500, 4, 8)],
    "a fleet of 3 big peers and a laptop": [("mine", 1000, 4, 8)] * 3 + [("b", 100, 4, 8)],
    "a fleet of 3 big peers and 2 laptops": [("mine", 1000, 4, 8)] * 3
    + [("b", 100, 4, 8), ("c", 100, 4, 8)],
}
TABLES_PER_ARCHIVE = 4.2
HOLDERS = 3
GIB = 1 << 30


def holders(board, sites, job=None):
    if job is None:
        lines = [f"peer {peer} {weight}" for peer, weight in board.items()]
    else:
        lines = [f"job {job}"] + [
            f"offer {peer} {fleet} {storage * GIB} {cores * 1000} {memory * GIB} 1"
            for peer, (storage, cores, memory, fleet) in board.items()
        ] + [f"data-centre {peer}" for peer in list(board)[::3]]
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
    return sum(board[peer][0] for peer in peers) / sum(offer[0] for offer in board.values())


def most_loaded(board, chosen):
    held = dict.fromkeys(board, 0)
    for job, size in (("archive", 1), ("index", TABLES_PER_ARCHIVE)):
        for peers in chosen[job].values():
            for peer in peers:
                held[peer] += size
    total = sum(held.values())
    return max(held[peer] / total / share(board, [peer]) for peer in board)


def draw_fleets(peers, draw):
    fleets = {}
    while len(fleets) < len(peers):
        size = draw.choices(FLEET_SIZES, HOW_COMMON_FLEETS)[0]
        name = f"fleet-{len(fleets):05}"
        fleets |= dict.fromkeys(peers[len(fleets):len(fleets) + size], name)
    return fleets


def in_one_fleet(board, chosen, count):
    alone = sum(1 for peers in chosen.values() if len({board[p][3] for p in peers[:count]}) == 1)
    return f"{alone / len(chosen):.1%}"


def spread_over_fleets(board, sites):
    ignored = {peer: (*offer[:3], "same") for peer, offer in board.items()}
    before, _ = holders(ignored, sites, "archive")
    after, _ = holders(board, sites, "archive")
    held = dict.fromkeys(board, 0)
    for peers in after.values():
        for peer in peers:
            held[peer] += 1
    total = sum(held.values())
    loads = {peer: held[peer] / total / share(board, [peer]) for peer in board}
    most = max(loads, key=loads.get)
    print("    archive copies, ignoring fleets and with the second in another fleet")
    print(f"      all in one fleet              {in_one_fleet(board, before, HOLDERS)}, "
          f"{in_one_fleet(board, after, HOLDERS)}")
    print(f"      first two in one fleet        {in_one_fleet(board, before, 2)}, "
          f"{in_one_fleet(board, after, 2)}")
    print(f"      difference                    {moved(before, after)}")
    print(f"      most loaded archiver          {held[most] / total:.1%} of copies, "
          f"{loads[most]:.1f} times its share of storage")


def fleet_networks(sites):
    print(f"Fleets, {len(sites)} sites")
    for name, offers in FLEET_NETWORKS.items():
        print(f"  {name}")
        board = {f"peer-{i}": (*offer[1:], offer[0]) for i, offer in enumerate(offers)}
        spread_over_fleets(board, sites)
    print()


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
    storage = {
        f"peer-{index:05}": draw.choices(STORAGE_GIB, HOW_COMMON)[0] for index in range(peer_count)
    }
    fleets = draw_fleets(list(storage), random.Random(seed))
    board = {
        peer: (offered, *draw.choice(HARDWARE), fleets[peer]) for peer, offered in storage.items()
    }
    sites = [f"site-{index:06}.test" for index in range(site_count)]
    if fill:
        filling(storage, sites)

    joined = board | {"peer-new": (500, 2, 4, "fleet-new")}
    leaver = draw.choice(sorted(board))
    left = {peer: offer for peer, offer in board.items() if peer != leaver}
    growers = draw.sample(sorted(board), max(1, peer_count // 100))
    grown = board | {peer: (board[peer][0] * 2, *board[peer][1:]) for peer in growers}

    wanted = min(HOLDERS, peer_count)
    print(f"{peer_count} peers, {site_count} sites, {wanted} holders each")
    chosen = {}
    for job in ("archive", "index"):
        before, nanoseconds = holders(board, sites, job)
        chosen[job] = before
        short = sum(1 for peers in before.values() if len(set(peers)) != wanted)
        print(f"  {job}")
        print(f"    sites with too few holders      {short}")
        print(f"    one ranking takes               {nanoseconds / 1_000_000:.3f} ms")
        for change, after in (
            ("a peer joins", joined),
            ("a peer leaves", left),
            (f"{len(growers)} double their storage", grown),
        ):
            print(f"    {change:31} {moved(before, holders(after, sites, job)[0])}")
    spread_over_fleets(board, sites)
    print("  share of all storage")
    print(f"    the peer that joins             {share(joined, ['peer-new']):.2%}")
    print(f"    the peer that leaves            {share(board, [leaver]):.2%}")
    print(f"    gained by doubling              {share(grown, growers) - share(board, growers):.2%}")
    print(f"  most loaded peer                  {most_loaded(board, chosen):.2f} times its share of storage")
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
    fleet_networks([f"site-{index:06}.test" for index in range(arguments.sites)])
    for peer_count in arguments.peers:
        simulate(peer_count, arguments.sites, arguments.seed, arguments.fill)


if __name__ == "__main__":
    main()
