import contextlib
import json
import multiprocessing
import os
import re
import statistics
import sys
import time
import uuid
from collections import Counter, defaultdict, deque
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, replace
from datetime import datetime, timedelta, timezone

from .comparison import ComparisonWorld, SCENARIOS, mount, release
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
    peer = result['reader']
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
        result['answer']['outcome'] = 'test deadline' if code == 124 else 'reported failure'
        raise ValueError(output.strip())
    if result['holders'] and '1 of 1 peers answered' not in output:
        result['answer']['outcome'] = 'missing holder coverage'
        raise ValueError('Missing holder coverage: ' + output)
    rows = output.splitlines()[1:-1]
    if question == 'history':
        correct = len({row.split()[-1] for row in rows}) == len(rows) == world.scenario.pages
    elif question == 'live':
        correct = len(rows) == 1 and 0 < int(rows[0]) <= len(world.requests())
    else:
        correct = len(rows) == 1 and int(rows[0]) == world.scenario.pages
    result['answer']['outcome'] = 'live count within observed requests' if question == 'live' else 'correct'
    if not correct:
        warnings = ('awaiting indexing', 'incomplete', 'coverage unknown', 'No archived captures confirmed',
                    'No captures on the answering holders', 'Missing sites:')
        warned = any(warning in output for warning in warnings)
        result['answer']['outcome'] = 'reported incomplete' if warned else 'wrong answer without error'
        raise ValueError(result['answer']['outcome'] + ': ' + output)


def site_load(requests, result):
    metrics = result['metrics']
    seconds = metrics['crawl_seconds']
    result['requests'] = requests
    times = defaultdict(list)
    events = defaultdict(list)
    for request in requests:
        host = request['host']
        start = datetime.fromisoformat(request['time'].replace('Z', '+00:00'))
        times[host].append(start)
        end = start + timedelta(milliseconds=request['duration_ms'])
        events[host].extend([(start, 1), (end, -1)])
    sites = result['sites'] = {}
    for host, arrivals in times.items():
        window = deque()
        peak = 0
        arrivals.sort()
        for arrival in arrivals:
            while window and arrival - window[0] >= timedelta(seconds=1):
                window.popleft()
            window.append(arrival)
            peak = max(peak, len(window))
        sites[host] = {'requests': len(arrivals), 'requests_per_second': len(arrivals) / seconds,
                       'peak_in_one_second': peak}
        active = 0
        overlap = 1
        for _, delta in sorted(events[host]):
            active += delta
            overlap = max(overlap, active)
        sites[host]['peak_overlap'] = overlap
        if len(arrivals) > 1:
            sites[host]['minimum_gap_seconds'] = min((b - a).total_seconds() for a, b in zip(arrivals, arrivals[1:]))
    gaps = [s['minimum_gap_seconds'] for s in sites.values() if 'minimum_gap_seconds' in s]
    if gaps:
        metrics['minimum_site_gap_seconds'] = min(gaps)
    metrics['requests_per_second'] = len(requests) / seconds
    metrics['busiest_site_requests_per_second'] = max((s['requests_per_second'] for s in sites.values()), default=0)
    metrics['peak_site_requests_in_one_second'] = max((s['peak_in_one_second'] for s in sites.values()), default=0)
    metrics['peak_site_overlap'] = max((s['peak_overlap'] for s in sites.values()), default=0)
    if requests:
        result['mean_body_bytes'] = statistics.mean(r['bytes_sent'] for r in requests)
    result['fetch_addresses'] = sorted({r['client'].rsplit(':', 1)[0] for r in requests})


def check_requests(requests, expected):
    seen = Counter(f"http://{r['host']}{r['target']}" for r in requests)
    if expected - seen or seen.keys() - expected.keys():
        raise ValueError(f'Missing visits: {sum((expected - seen).values())}. Unexpected addresses: '
                         f'{len(seen.keys() - expected.keys())}. See crawl log.')
    for request in requests:
        expected_status = 302 if request['host'] == 'status.test' else 200
        if request['status'] != expected_status or request['client_closed_early']:
            raise ValueError(f"Unexpected response from {request['host']}{request['target']}: {request['status']}")


def sample(world, result, pages, holders):
    metrics = result['metrics']
    expected = Counter(pages.keys())
    if world.scenario.load == 'history':
        expected[next(iter(pages))] = world.scenario.pages
    started = time.monotonic()

    def collect():
        result['crawls_at_capture_limit'] = world.crawl(pages)
        return time.monotonic() - started

    def observe():
        records = world.copies()
        ready = [r for r in records.values() if world.kept(r, holders)]
        if ready and len(world.peers) >= 3:
            metrics.setdefault('first_three_observed_seconds', time.monotonic() - started)
        return records, ready

    def live_question(crawl):
        while not crawl.done() and len(world.requests()) < 3:
            time.sleep(0.2)
        if crawl.done() or not world.status_of(world.writer)['activeCrawls']:
            raise ValueError('Crawl ended before the question')
        ask(world, result)

    with ThreadPoolExecutor(2) as pool:
        crawl = pool.submit(collect)
        question = pool.submit(live_question, crawl) if world.scenario.question == 'live' else None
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
        requests = world.requests()
        site_load(requests, result)
        check_requests(requests, expected)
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
        metrics['captures_per_second'] = len(records) / metrics['crawl_seconds']
        result['copies'] = records
        elapsed = time.monotonic() - started
        metrics.update(all_observed_seconds=elapsed, kept_per_second=world.scenario.pages / elapsed)
        if question:
            question.result()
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
    if result['holders']:
        holders = world.predict(result['peers'], result['holders'])
        result['holders_after_join'] = holders
        result['weights_after_join'] = world.weights
        deadline = time.monotonic() + 120
        while True:
            copies = world.copies()
            if records.keys() == copies.keys() and all(world.kept(r, holders) for r in copies.values()):
                break
            if time.monotonic() >= deadline:
                movement(world, result, 'join_holders', records, traffic)
                raise TimeoutError('Not all captures reached the predicted holders after the join')
            time.sleep(0.5)
        result['metrics']['join_holders_observed_seconds'] = time.monotonic() - started
        movement(world, result, 'join_holders', records, traffic)


def trial(world, way, result):
    pages = json.loads(run('docker', 'exec', world.container('server'), 'cat', '/tmp/pages.json'))
    if world.scenario.load == 'history':
        pages = {'http://sample.test/set/0': pages['http://sample.test/set/0']}
    result['pages'] = pages
    ids = world.membership()
    result['peers'] = ids
    holders = world.placement(way, ids, pages)
    result['holders'] = holders
    if holders:
        result['weights'] = world.weights
    result['crawls'] = world.crawls
    if world.scenario.question:
        result['reader'] = world.reader(holders)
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
    if holders and world.others and world.scenario.question and any(
            result['reader'] in record['peers'] for record in records.values()):
        raise ValueError('The asking peer has a copy')
    if world.newcomer:
        join(world, result, records, end)
    elif world.scenario.network == 'restart':
        copies = holders.get('sample.test') or next(iter(records.values()))['peers']
        peer = next(p for p in copies if p != result['reader'])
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
        worst = min if key in ('captures_per_second', 'kept_per_second', 'minimum_site_gap_seconds') else max
        stats[key] = {'median': statistics.median(values), 'worst': worst(values)}
    return stats


def builds(ways):
    for way in ways:
        info = {}
        target = release(way, info)
        command = ('docker', 'run', '--rm', '--volume', mount(target), IMAGE)
        if way == 'origin-main':
            version = run(*command, '/target/release/owc', '--version').strip()
            match = re.fullmatch(r'owc (\d+)\.(\d+)\.(\d+)', version)
            if not match or tuple(map(int, match.groups())) < (0, 1, 30):
                sys.exit(f'The baseline must be owc 0.1.30 or later to seal chunks after eight seconds. Found {version}.')
        info['release_sha256'] = run(*command, 'sha256sum', '/target/release/owc').split()[0]
        yield way, (target, info)


def column(name, scenario, way, folder, dry):
    tag = folder.name
    output = folder / f'{way}.json'
    report = {'scenario': name, **asdict(scenario), 'way': way, 'dry': bool(dry), 'runs': [],
              'limits': {'copies': 3, 'seal_age_seconds': 8, 'peer_memory_bytes': 3 << 30, 'pace': 'shipped settings; no harness throttle'},
              'calculated': ['rates', 'peak_site_overlap', 'mean_body_bytes', 'median', 'worst'],
              'copy_time': 'from crawl start until observed in WARCs, not disk confirmation',
              'traffic': 'eth0 counters include background traffic; SQL bytes exclude lookups and transport'}
    print(tag, scenario, output, flush=True)
    print('Requests and captures per second use the same crawl interval. One host per site.')
    print('Calculated rates; copy times from crawl start until observed, not disk confirmations.')
    print('No harness throttle. Requested captures:', scenario.pages)
    if way == 'holders':
        print('Site limit: the dispatcher adapts the site pace dynamically across fetchers (up to 1,000 req/s).')
    else:
        print('Site limit: each fetcher waits at least a second between requests to a site.')
    if scenario.question:
        print('Connections per question unavailable. Interface bytes include other traffic.')
    return report


def run_trial(world, name, way, result, dry, log_path, saved):
    with log_path.open('w', buffering=1) as log, contextlib.redirect_stdout(log), contextlib.redirect_stderr(log):
        try:
            world.up(name)
            try:
                trial(world, way, result)
            finally:
                if dry:
                    try:
                        result['peer_peak_bytes'] = world.each(world.memory_peak)
                    except Exception as error:
                        result['memory_unavailable'] = str(error)
                world.down()
        except Exception as error:
            result['failure'] = f'{type(error).__name__}: {error}'
    saved.write_text(json.dumps(result))


def attempt(scenario, report, group, folder, target, i, dry):
    way = report['way']
    output = folder / f'{way}.json'
    start = time.monotonic()
    result = {'started': datetime.now(timezone.utc).isoformat(), 'load_average': os.getloadavg(), 'metrics': {}}
    report['runs'].append(result)
    world = ComparisonWorld(scenario, group, target)
    report['command_deadlines_seconds'] = world.command_seconds
    report['cgroup_parent'] = world.cgroup_parent
    deadline = report['trial_deadline_seconds'] = min(2700, 420 + world.command_seconds['crawl'])
    log = folder / f'{way}-{i}.log'
    saved = log.with_suffix('.result')
    process = multiprocessing.Process(target=run_trial, args=(world, folder.name, way, result, dry, log, saved))
    process.start()
    process.join(deadline)
    if process.exitcode == 0:
        result.update(json.loads(saved.read_text()))
        saved.unlink()
    else:
        if process.exitcode is None:
            process.kill()
            process.join()
            result['failure'] = f'Trial deadline: {deadline} seconds'
        else:
            result['failure'] = f'Trial exited with status {process.exitcode}'
        with log.open('a') as stream:
            print(result['failure'], file=stream)
        world.name = folder.name
        world.down()
    result['load_average_end'] = os.getloadavg()
    result['wall_seconds'] = time.monotonic() - start
    print(way, i, round(result['wall_seconds'], 1), 's, load', result['load_average'], result.get('failure', 'OK'),
          result.get('answer', {}).get('outcome', ''), flush=True)
    if result.get('crawls_at_capture_limit'):
        print('  Crawls reaching the requested capture limit:', result['crawls_at_capture_limit'])
    if 'mean_body_bytes' in result:
        print(f"  Mean body {result['mean_body_bytes']:.1f} bytes. Page list in {output.name}.")
    output.write_text(json.dumps(report, indent=2))


def table(reports):
    lines = ['Calculated rates. Successful runs only: median / worst', f"{'':40}" + ''.join(f"  {r['way']:>23}" for r in reports)]
    outcomes = []
    for report in reports:
        failures = sum('failure' in run for run in report['runs'])
        outcomes.append(f"{failures} failed of {len(report['runs'])}")
    lines.append(f"{'runs':40}" + ''.join(f'  {outcome:>23}' for outcome in outcomes))
    keys = sorted({key for r in reports for key in r.get('summary', {})})
    for key in keys:
        row = f'{key:40}'
        for report in reports:
            stats = report.get('summary', {}).get(key)
            value = f"{stats['median']:.5g} / {stats['worst']:.5g}" if stats else '—'
            row += f'  {value:>23}'
        lines.append(row)
    if reports[0]['question']:
        lines.append('Connections per question unavailable. SQL workers are not connections.')
    for report in reports:
        if 'release_sha256' in report:
            lines.append(f"{report['way']}: {report.get('revision', 'supplied binary')}, SHA-256 {report['release_sha256']}")
        for i, trial in enumerate(report['runs'], 1):
            load = ' '.join(f'{value:.2f}' for value in trial['load_average'])
            lines.append(f"{report['way']} {i}: {trial['wall_seconds']:.1f} s, load {load}, {trial.get('failure', 'OK')}")
    return '\n'.join(lines)


def reduced(name, full_peers=False):
    scenario = SCENARIOS[name]
    peers = min(5 if scenario.network == 'join' or scenario.question else 4, scenario.peers)
    pages = {'big': 12, 'small': 10, 'fetch': 12, 'join': 8, 'live': 10}.get(name, scenario.pages)
    return replace(scenario, peers=scenario.peers if full_peers else peers, pages=pages)


def compare(name, ways, group, folder, releases, dry):
    scenario = reduced(name, full_peers=dry == 'pages') if dry else SCENARIOS[name]
    folder.mkdir(parents=True)
    reports = [column(name, scenario, way, folder, dry) for way in ways]
    for report in reports:
        report.update(releases[report['way']][1])
    for i in range(1, 2 if dry else 6):
        for report in reports:
            stop = os.getenv('STOP_AT')
            if stop and datetime.now(timezone.utc) >= datetime.fromisoformat(stop):
                sys.exit(f'Stopped before {name} {report["way"]} trial {i} at {stop}')
            target = releases[report['way']][0]
            attempt(scenario, report, group, folder, target, i, dry)
    for report in reports:
        report['summary'] = summary(report['runs'])
        (folder / (report['way'] + '.json')).write_text(json.dumps(report, indent=2))
    runs = [run for r in reports for run in r['runs']]
    completed = [r for r in runs if 'failure' not in r]
    for run in completed:
        if any(run[k] != completed[0][k] for k in ('pages', 'peers')):
            sys.exit('Different pages or peer identities. Results cannot be compared.')
    text = table(reports)
    (folder / 'summary.txt').write_text(text + '\n')
    print(text)
    return any('failure' in r for r in runs)


def main():
    name = os.getenv('SCENARIO') or 'count'
    way = os.getenv('WAY') or 'holders'
    dry = os.getenv('DRY', '0')
    if dry not in ('0', '1', 'pages'):
        sys.exit('Use DRY=1 to reduce peers and pages, DRY=pages to reduce only pages or DRY=0 for full sizes.')
    if dry == '0':
        dry = False
    ways = ('origin-main', 'holders')
    if name not in (*SCENARIOS, 'all', 'questions') or way not in (*ways, 'all'):
        sys.exit('Choose WAY=all, origin-main or holders and SCENARIO=all, questions, ' + ', '.join(SCENARIOS))
    group = checked(os.getenv('WORLD') or 'compare')
    names = list(SCENARIOS) if name == 'all' else [name]
    if name == 'questions':
        names = [n for n, scenario in SCENARIOS.items() if scenario.question and scenario.peers > 1]
    if way != 'all' and not (dry and not os.getenv('WAY')):
        ways = (way,)
    folder = FOLDER / '_results' / f'{group}-{name}-{"dry" if dry else way}-{uuid.uuid4().hex[:8]}'
    print(folder, flush=True)
    releases = dict(builds(ways))
    failed = False
    for n in names:
        failed |= compare(n, ways, group, folder / f'{folder.name}-{n}' if len(names) > 1 else folder, releases, dry)
    sys.exit(int(failed))


if __name__ == '__main__':
    main()
