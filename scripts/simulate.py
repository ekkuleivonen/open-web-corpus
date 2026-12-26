import argparse
import os
import random
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PROGRAM = ROOT / "target" / "release" / ("owc-ranking.exe" if os.name == "nt" else "owc-ranking")
KINDS = {
    "server": ((1000, 2000, 4000), ((4, 16), (8, 32), (16, 64)), 3),
    "desktop": ((200, 400), ((4, 8), (6, 16)), 2),
    "laptop": ((60, 120, 200, 400), ((4, 4), (4, 8), (6, 16)), 1),
}
NETWORKS = {
    1: {"laptop": 1},
    3: {"server": 1, "laptop": 2},
    10: {"server": 2, "desktop": 3, "laptop": 5},
}
LOADS = (10, 50, 80, 120)
FLEET_NETWORKS = {
    "a fleet of 3": [("mine", 500, 4, 8)] * 3,
    "a fleet of 3 and 2 other peers, all equal": [("mine", 500, 4, 8)] * 3
    + [("b", 500, 4, 8), ("c", 500, 4, 8)],
    "a fleet of 3 big peers and a laptop": [("mine", 1000, 4, 8)] * 3 + [("b", 100, 4, 8)],
    "a fleet of 3 big peers and 2 laptops": [("mine", 1000, 4, 8)] * 3
    + [("b", 100, 4, 8), ("c", 100, 4, 8)],
}
PAIRS = {
    "connection": (("direct", "connection=2"), ("relayed", "connection=0")),
    "disk": (("fast", ""), ("slow", "slow-disk")),
}
HOLDERS = 3
INVITERS = ((1, 10), (3, 10), (3, 30))
DAYS = 364
DAYTIME = range(8, 20)
GIB = 1 << 30


def total_step(size):
    step, value = 0, 1
    while 2 * (size - value) >= (following := -(-value * 11 // 10)) - value:
        step, value = step + 1, following
    return step


def holders(board, sites, job, size=None):
    total = size and total_step(size)
    lines = [f"job {job}"] + [
        f"offer {peer} {fleet} {storage * GIB} {cores * 1000} {memory * GIB} renders"
        + ("" if size is None else f" step={step} total={total}")
        + "".join(f" {fact}" for fact in facts)
        for peer, (storage, cores, memory, fleet, step, *facts) in board.items()
    ]
    lines += [f"key {site}" for site in sites]
    done = subprocess.run(
        [PROGRAM], input="\n".join(lines) + "\n", capture_output=True, text=True, check=True
    )
    printed = done.stdout.splitlines()
    chosen = {}
    for line in printed[1:]:
        site, _, peers = line.partition("\t")
        chosen[site] = tuple(peers.split())
    return chosen, [int(n) / 1_000_000 for n in printed[0].split()[1:]]


def arrivals(before, after):
    return sum(len(set(after[site]) - set(before[site])) for site in after)


def moved(before, after):
    return arrivals(before, after) / sum(len(peers) for peers in after.values())


def share(board, peers):
    return sum(board[peer][0] for peer in peers) / sum(offer[0] for offer in board.values())


def in_one_fleet(board, chosen, count):
    alone = sum(1 for peers in chosen.values() if len({board[p][3] for p in peers[:count]}) == 1)
    return f"{alone / len(chosen):.1%}"


def spread_over_fleets(board, sites):
    ignored = {peer: (*offer[:3], "same", 1) for peer, offer in board.items()}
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
    print(f"      difference                    {moved(before, after):.2%} of copies move")
    print(f"      most loaded archiver          {held[most] / total:.1%} of copies, "
          f"{loads[most]:.1f} times its share of storage")


def fleet_networks(sites):
    print(f"Fleets, {len(sites)} sites")
    for name, offers in FLEET_NETWORKS.items():
        print(f"  {name}")
        board = {f"peer-{i}": (*offer[1:], offer[0], 1) for i, offer in enumerate(offers)}
        spread_over_fleets(board, sites)
    print()


def pairs(sites):
    print("Ten equal peers that are always on. Two of them differ in one thing. Each figure is a share of all copies or work.")
    print("  data       peer       archive    tables     crawls     fetches")
    for load in (10, 50, 80):
        for (first, fact), (second, other) in PAIRS.values():
            board = {f"peer-{i}": (1000, 4, 8, f"peer-{i}", 3) for i in range(8)}
            board |= {first: (1000, 4, 8, first, 3, fact), second: (1000, 4, 8, second, 3, other)}
            size = 10_000 * GIB * load // 100 // HOLDERS
            shares = {}
            for job in ("archive", "index", "dispatch", "fetch"):
                count = HOLDERS if job in ("archive", "index") else 1
                named = [p for peers in holders(board, sites, job, size)[0].values() for p in peers[:count]]
                shares[job] = {peer: named.count(peer) / len(named) for peer in (first, second)}
            for peer in (first, second):
                cells = "".join(f"{share[peer]:.1%}".ljust(11) for share in shares.values())
                print(f"  {f'{load}% full':11}{peer:11}{cells}".rstrip())
    print()


def hours_on(peers, seed):
    draw = random.Random(seed)
    hours = {}
    for peer in peers:
        hours[peer] = set()
        for day in range(DAYS):
            start, length = draw.randint(8, 15), draw.randint(5, 11)
            if draw.random() >= (0.25 if day % 7 >= 5 else 0.1):
                hours[peer].update(range(24 * day + start, 24 * day + start + length))
    return hours


def reach(chosen, hours, window):
    window = [24 * day + hour for day in range(DAYS) for hour in window]
    known = {}
    for peers in chosen.values():
        if peers not in known:
            on = set().union(*(hours[peer] for peer in peers))
            known[peers] = sum(hour in on for hour in window) / len(window)
    return sum(known[peers] for peers in chosen.values()) / len(chosen)


def invitations(keys, seed):
    print("Invitations made on a laptop that is off again when someone joins. Laptops are on for 5 to 11 hours on most days.")
    print("Each figure is the share of invitations with at least one ranked contact on.")
    print("  always on      laptops    first 4 days    after that")
    for steady, laptops in INVITERS:
        names = [f"laptop-{i}" for i in range(laptops)]
        hours = hours_on(names, seed) | {f"server-{i}": set(range(24 * DAYS)) for i in range(steady)}
        cells = []
        for step in (1, 3):
            board = {f"server-{i}": (1000, 4, 8, "servers", step) for i in range(steady)}
            board |= {name: (200, 4, 8, name, 1) for name in names}
            shares = []
            for i, inviter in enumerate(names):
                others = {peer: offer for peer, offer in board.items() if peer != inviter}
                off = set(range(24 * DAYS)) - hours[inviter]
                for contacts in holders(others, keys[i::laptops], "contact", GIB)[0].values():
                    on = off & set().union(*(hours[peer] for peer in contacts))
                    shares.append(len(on) / len(off))
            cells.append(f"{sum(shares) / len(shares):.1%}")
        print(f"  {steady:<15}{laptops:<11}{cells[0]:16}{cells[1]}")
    print()


def only_laptops(sites, seed):
    print("Laptops alone, each on for 5 to 11 hours on most days. Day is from 8 to 20 h. Full means three copies as a share of all offers.")
    print("Each pair is three to six copies, then three for everyone. Data moved counts every copy that arrives, in GiB.")
    print("                               data that a question reaches   data moved when")
    print("  laptops  data       copies   by day         at night        first placed     it grows 10%     a server joins")
    for count in (6, 40):
        draw = random.Random(seed)
        offers = [(draw.choice(KINDS["laptop"][0]), *draw.choice(KINDS["laptop"][1])) for _ in range(count)]
        hours = hours_on([f"laptop-{i}" for i in range(count)], seed)
        for load in (10, 30, 50, 80):
            results = []
            for step in (KINDS["laptop"][2], 3):
                board = {f"laptop-{i}": (*offer, f"laptop-{i}", step) for i, offer in enumerate(offers)}
                size = sum(offer[0] for offer in offers) * GIB * load // 100 // HOLDERS

                def place(peers=board, size=size):
                    return [holders(peers, sites, job, size)[0] for job in ("archive", "index")]

                def gib(before, after):
                    archive, index = (arrivals(old, new) for old, new in zip(before, after))
                    return (archive + 4 * index) / 5 / len(sites) * size / GIB

                before = place()
                if step < 3:
                    joined = place(board | {"server": (1000, 4, 16, "server", 3)})
                results.append((
                    sum(map(len, before[1].values())) / len(sites),
                    reach(before[1], hours, DAYTIME), reach(before[1], hours, set(range(24)) - set(DAYTIME)),
                    gib([dict.fromkeys(sites, ())] * 2, before), gib(before, place(size=size * 11 // 10)),
                    gib(before, joined),
                ))
            six, three = results
            cells = [f"{six[0]:.1f}"] + [f"{a:.0%}, {b:.0%}" for a, b in zip(six[1:3], three[1:3])]
            cells += [f"{a:.0f}, {b:.0f}" for a, b in zip(six[3:], three[3:])]
            widths = (9, 15, 16, 17, 17, 0)
            print(f"  {count:<9}{f'{load}% full':11}" + "".join(cell.ljust(width) for cell, width in zip(cells, widths)))
    print()


def network(count, seed):
    draw = random.Random(seed)
    steady = count // 10
    kinds = NETWORKS.get(count) or {
        "server": steady, "desktop": 3 * steady, "laptop": count - 4 * steady
    }
    return {
        f"{kind}-{i:04}": (
            draw.choice(KINDS[kind][0]), *draw.choice(KINDS[kind][1]), f"{kind}-{i}", KINDS[kind][2]
        )
        for kind, number in kinds.items() for i in range(number)
    }


def on_servers(chosen):
    copies = [peer for group in chosen.values() for peer in group]
    return sum(peer.startswith("server") for peer in copies) / len(copies)


def simulate(count, sites, seed):
    board = network(count, seed)
    servers = [peer for peer in board if peer.startswith("server")]
    room = sum(board[peer][0] for peer in servers or board) * GIB
    changes = {"joins": board | {"server-new": (2000, 8, 32, "new", 3)}}
    if servers:
        changes["leaves"] = {peer: offer for peer, offer in board.items() if peer != servers[0]}
        changes["falls"] = board | {servers[0]: (*board[servers[0]][:4], 2)}
    print(f"{count} peers, {len(servers)} of them servers that are always on")
    print("                 on servers           a question  crawls on   copies that move when a server      when data")
    print("  data           archive    tables    asks        servers     joins      leaves     falls        grows 10%")
    for load in (None, *LOADS):
        size = load and room * load // 100 // min(HOLDERS, count)

        def place(peers=board, size=size):
            return {job: holders(peers, sites, job, size)[0] for job in ("archive", "index")}

        before = place()
        crawls, times = holders(board, sites, "dispatch", size)
        crawls = {site: group[:1] for site, group in crawls.items()}
        asked = {peer for group in before["index"].values() for peer in group}

        def move(after):
            archive, index = (moved(before[job], after[job]) for job in before)
            return f"{(archive + 4 * index) / 5:.1%}"

        moves = [move(place(changes[name])) if name in changes else "–" for name in ("joins", "leaves", "falls")]
        moves.append(move(place(size=size * 11 // 10)) if size else "–")
        cells = [
            f"{on_servers(before['archive']):.0%}", f"{on_servers(before['index']):.0%}",
            f"{len(asked)}", f"{on_servers(crawls):.0%}", *moves,
        ]
        name = f"{load}% full" if load else "offers alone"
        widths = (11, 10, 12, 12, 11, 11, 13, 0)
        print(f"  {name:15}" + "".join(cell.ljust(width) for cell, width in zip(cells, widths)))
    print("  Crawls that change dispatcher when a server joins, leaves and drops to step 2")
    for size in (None, room // min(HOLDERS, count)):
        before = holders(board, sites, "dispatch", size)[0]
        cells = []
        for name in ("joins", "leaves", "falls"):
            after = name in changes and holders(changes[name], sites, "dispatch", size)[0]
            changed = after and sum(before[site][0] != after[site][0] for site in sites) / len(sites)
            cells.append(f"{changed:.1%}" if after else "–")
        print(f"  {'with steps' if size else 'offers alone':15}" + ", ".join(cells))
    print(f"  One ranking takes {times[0]:.3f} ms and one plan {times[1]:.3f} ms.")
    print()


def main():
    parser = argparse.ArgumentParser(
        description="Show where the ranking puts data and how much moves when peers or the amount of data change."
    )
    parser.add_argument("--peers", type=int, nargs="+", default=[1, 3, 10, 100])
    parser.add_argument("--sites", type=int, default=5000)
    parser.add_argument("--seed", type=int, default=7)
    arguments = parser.parse_args()
    sites = [f"site-{index:06}.test" for index in range(arguments.sites)]
    fleet_networks(sites)
    pairs(sites)
    invitations(sites, arguments.seed)
    only_laptops(sites, arguments.seed)
    print("Full means three copies as a share of the servers’ room, or of everyone’s without a server.")
    print("Offers alone is the ranking for a board without any step or total. Moves count tables as four fifths.")
    print()
    for count in arguments.peers:
        simulate(count, sites, arguments.seed)


if __name__ == "__main__":
    main()
