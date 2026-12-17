import contextlib
import json
import os
import statistics
import sys
import time
import uuid
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict
from datetime import datetime, timezone

from .comparison import ComparisonWorld, SCENARIOS, mount, release, unavailable
from .world import FOLDER, IMAGE, checked, run

COUNT = "SELECT count(*) FROM captures WHERE site='sample.test'"
QUESTIONS = {
    'count': COUNT,
    'live': COUNT,
    'down': COUNT,
    'history': "SELECT observed_at, capture_id FROM captures WHERE url='http://sample.test/set/0' ORDER BY observed_at",
    'join': "SELECT count(DISTINCT c.capture_id) FROM captures c JOIN dom d USING (capture_id) "
            "JOIN documents t USING (capture_id) WHERE c.site='sample.test' AND length(t.text) >= 0",
}


def totals(status):
    jobs = [job for job in status['sql'] if job['role'] == 'requester']
    return {key: sum(job[key] for job in jobs) for key in ('calls', 'workers', 'sent_bytes', 'received_bytes')}


def ask(world, result):
    question = world.scenario.question
    peer = world.others[-1] if world.others else world.writer
    before = totals(world.status_of(peer))
    tx, rx = world.traffic(peer)
    start = time.monotonic()
    code, output = world.run_owc(peer, ['sql', QUESTIONS[question]])
    elapsed = time.monotonic() - start
    sent, received = world.traffic(peer)
    after = totals(world.status_of(peer))
    result['answer'] = {'peer': peer, 'sql': QUESTIONS[question], 'exit': code, 'output': output,
                        'connections': None, 'connections_reason': 'Not exposed by the peer'}
    metrics = result['metrics']
    metrics.update(question_seconds=elapsed, question_interface_tx_bytes=sent - tx, question_interface_rx_bytes=received - rx)
    if after['calls'] > before['calls']:
        for key in ('workers', 'sent_bytes', 'received_bytes'):
            metrics['sql_' + key] = after[key] - before[key]
    if code:
        result['answer']['outcome'] = 'reported failure'
        raise ValueError(output.strip())
    rows = output.splitlines()[1:-1]
    if question == 'history':
        correct = len({row.split()[-1] for row in rows}) == len(rows) == world.scenario.pages
    elif question == 'live':
        correct = len(rows) == 1 and 0 < int(rows[0]) <= len(world.requests())
    else:
        correct = len(rows) == 1 and int(rows[0]) == world.scenario.pages
    result['answer']['outcome'] = 'live count within observed requests' if question == 'live' else 'correct'
    if not correct:
        warnings = ('awaiting indexing', 'incomplete', 'coverage unknown', 'No archived captures confirmed')
        warned = any(warning in output for warning in warnings)
        result['answer']['outcome'] = 'reported incomplete' if warned else 'wrong answer without error'
        raise ValueError(result['answer']['outcome'] + ': ' + output)


def site_load(requests, result):
    metrics = result['metrics']
    seconds = metrics['crawl_seconds']
    counts = Counter(r['host'] for r in requests)
    result['sites'] = {host: {'requests': n, 'requests_per_second': n / seconds} for host, n in counts.items()}
    metrics['requests_per_second'] = len(requests) / seconds
    metrics['busiest_site_requests_per_second'] = max(counts.values(), default=0) / seconds
    if requests:
        result['mean_body_bytes'] = statistics.mean(r['bytes_sent'] for r in requests)
    result['fetch_addresses'] = sorted({r['client'].rsplit(':', 1)[0] for r in requests})


def sample(world, result, pages, holders):
    metrics = result['metrics']
    expected = Counter([next(iter(pages))] * world.scenario.pages) if world.scenario.load == 'history' else Counter(pages.keys())
    started = time.monotonic()

    def collect():
        world.crawl(pages)
        return time.monotonic() - started

    def observe():
        records = world.copies()
        ready = [r for r in records.values() if (set(holders) <= set(r['peers']) if holders
                                               else len(r['peers']) >= min(3, len(world.peers)))]
        if ready and len(world.peers) >= 3:
            metrics.setdefault('first_three_observed_seconds', time.monotonic() - started)
        return records, ready

    with ThreadPoolExecutor(1) as pool:
        crawl = pool.submit(collect)
        if world.scenario.question == 'live':
            while not crawl.done() and len(world.requests()) < 3:
                time.sleep(0.2)
            if not world.status_of(world.writer)['activeCrawls']:
                raise ValueError('Crawl ended before the question')
            ask(world, result)
        while not crawl.done() and world.others:
            if observe()[1]:
                break
            time.sleep(0.5)
        try:
            metrics['crawl_seconds'] = crawl.result()
        except Exception:
            metrics['crawl_seconds'] = time.monotonic() - started
            site_load(world.requests(), result)
            raise
    metrics['captures_per_second'] = world.scenario.pages / metrics['crawl_seconds']
    site_load(world.requests(), result)
    if world.scenario.load == 'fetch' and len(result['fetch_addresses']) < 2:
        raise ValueError('Only one fetcher reached the site')
    deadline = time.monotonic() + 120
    while True:
        records, ready = observe()
        if Counter(r['url'] for r in ready) == expected and len(records) == world.scenario.pages:
            break
        if time.monotonic() >= deadline:
            raise TimeoutError(f'Only {len(ready)}/{world.scenario.pages} captures observed on the required peers')
        time.sleep(0.5)
    result['copies'] = records
    elapsed = time.monotonic() - started
    metrics.update(all_observed_seconds=elapsed, kept_per_second=world.scenario.pages / elapsed)
    return records


def movement(world, result, phase, before, traffic):
    after = world.copies()
    result[phase] = after
    final = world.each(world.traffic)
    metrics = result['metrics']
    metrics[phase + '_interface_tx_bytes'] = sum(final[p][0] - traffic[p][0] for p in world.peers)

    def locations(records):
        return {(key, peer) for key, record in records.items() for peer in record['peers']}

    old, new = locations(before), locations(after)
    metrics[phase + '_copies_added'] = len(new - old)
    metrics[phase + '_copies_removed'] = len(old - new)
    return after, final


def join(world, result, records, traffic):
    peer = world.newcomer
    started = time.monotonic()
    world.owc(peer, 'peer', 'start')
    world.wait_for_neighbours([peer])
    pending = set(world.peers) - {peer}
    while pending:
        pending = {p for p in pending if result['peers'][peer] not in world.status_of(p)['fleetIds']}
        if time.monotonic() - started > 90:
            raise TimeoutError(f'New peer still unknown to {sorted(pending)}')
        if pending:
            time.sleep(0.5)
    result['metrics']['join_known_seconds'] = time.monotonic() - started
    movement(world, result, 'join', records, traffic)


def trial(world, way, result):
    pages = json.loads(run('docker', 'exec', world.container('server'), 'cat', '/tmp/pages.json'))
    if world.scenario.load == 'history':
        pages = {'http://sample.test/set/0': pages['http://sample.test/set/0']}
    result['pages'] = pages
    ids = world.membership()
    result['peers'] = ids
    holders = world.placement(way, ids, pages)
    result['holders'] = holders
    world.start()
    before = world.each(world.traffic)
    start = time.monotonic()
    time.sleep(5)
    after = world.each(world.traffic)
    result['idle_seconds'] = time.monotonic() - start
    result['idle_tx_bytes'] = {p: after[p][0] - before[p][0] for p in world.peers}
    metrics = result['metrics']
    metrics['idle_mean_tx_bytes_per_second'] = statistics.mean(result['idle_tx_bytes'].values()) / result['idle_seconds']
    records = sample(world, result, pages, holders)
    end = world.each(world.traffic)
    metrics['collection_interface_tx_bytes'] = sum(end[p][0] - after[p][0] for p in world.peers)
    if world.newcomer:
        join(world, result, records, end)
    elif world.scenario.network == 'restart':
        peer = next(p for p in next(iter(records.values()))['peers'] if p != world.others[-1])
        result['stopped'] = peer
        world.kill_peer(peer)
        try:
            ask(world, result)
        finally:
            stopped, traffic = movement(world, result, 'leave', records, end)
            world.owc(peer, 'peer', 'start')
            world.wait_for_neighbours([peer])
            movement(world, result, 'restart', stopped, traffic)
    elif world.scenario.question and world.scenario.question != 'live':
        ask(world, result)


def summary(runs):
    complete = [r['metrics'] for r in runs if 'failure' not in r]
    if not complete:
        return {}
    stats = {}
    for key in sorted(set.intersection(*(set(run) for run in complete))):
        values = [run[key] for run in complete]
        worst = min if key in ('captures_per_second', 'kept_per_second') else max
        stats[key] = {'median': statistics.median(values), 'worst': worst(values)}
    return stats


def main():
    name = os.getenv('SCENARIO') or 'count'
    way = os.getenv('WAY') or 'main'
    if name not in SCENARIOS or way not in ('origin-main', 'main', 'holders'):
        sys.exit('Choose WAY=origin-main, main or holders and SCENARIO=' + ', '.join(SCENARIOS))
    scenario = SCENARIOS[name]
    group = checked(os.getenv('WORLD') or 'compare')
    tag = f'{group}-{name}-{way}-{uuid.uuid4().hex[:8]}'
    folder = FOLDER / '_results' / tag
    folder.mkdir(parents=True)
    output = folder / 'result.json'
    report = {'scenario': name, **asdict(scenario), 'way': way, 'runs': [],
              'limits': {'copies': 3, 'seal_age_seconds': 8, 'pace': 'shipped settings; no harness throttle'},
              'calculated': ['rates', 'mean_body_bytes', 'median', 'worst'],
              'copy_time': 'from crawl start until observed in WARCs, not disk confirmation',
              'traffic': 'eth0 counters include background traffic; SQL bytes exclude lookups and transport'}
    print(tag, scenario, output, flush=True)
    reason = unavailable(scenario, way)
    if reason:
        report['skipped'] = reason
        output.write_text(json.dumps(report, indent=2))
        print('SKIPPED:', reason)
        return
    print('Requests and captures per second use the same crawl interval. One host per site.')
    print('Calculated rates; copy times from crawl start until observed, not disk confirmations.')
    print('Shipped pace (currently at most one request per second per fetcher per site). Crawl limit:', scenario.pages)
    if scenario.question:
        print('Connections per question unavailable. Interface bytes include other traffic.')
    target = release(way, report)
    report['release_sha256'] = run('docker', 'run', '--rm', '--volume', mount(target),
                                   IMAGE, 'sha256sum', '/target/release/owc').split()[0]
    for i in range(1, 6):
        result = {'started': datetime.now(timezone.utc).isoformat(), 'load_average': os.getloadavg(), 'metrics': {}}
        report['runs'].append(result)
        world = ComparisonWorld(scenario, group, target)
        with (folder / f'{i}.log').open('w') as log, contextlib.redirect_stdout(log), contextlib.redirect_stderr(log):
            try:
                world.up(tag)
                try:
                    trial(world, way, result)
                finally:
                    world.down()
            except Exception as error:
                result['failure'] = f'{type(error).__name__}: {error}'
        print(i, 'load', result['load_average'], result.get('failure', 'OK'),
              result.get('answer', {}).get('outcome', ''), flush=True)
        if 'mean_body_bytes' in result:
            print(f"  Mean body {result['mean_body_bytes']:.1f} bytes. Page list in result.json.")
        output.write_text(json.dumps(report, indent=2))
    report['summary'] = summary(report['runs'])
    failures = sum('failure' in r for r in report['runs'])
    print(f'{failures} failures in 5 runs. Successful runs only:')
    for key, stats in report['summary'].items():
        print(f"{key:40} median {stats['median']:.5g}  worst {stats['worst']:.5g}")
    output.write_text(json.dumps(report, indent=2))
    sys.exit(int(bool(failures)))


if __name__ == '__main__':
    main()
