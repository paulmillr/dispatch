#!/usr/bin/env python3
"""Helper regression gate over a captured test run. Missing observations never count as a passing replay."""
import argparse
from collections import Counter,defaultdict
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'captures'))
from store import component,files,inventory


def load(root):
    root=Path(root).absolute()
    mapping=json.loads((root/'tests.json').read_bytes())
    for key,value in mapping.items():component(key);component(value)
    grouped=defaultdict(list)
    for line in (root/'cases.jsonl').read_text().splitlines():
        if not line.strip():continue
        event=json.loads(line)
        case=event.get('case')
        if not isinstance(case,str) or len(case.split('/'))!=3:raise ValueError('invalid case identifier')
        for part in case.split('/'):component(part)
        grouped[case].append(event)
    result=[]
    for case,events in sorted(grouped.items()):
        ends=[row for row in events if row.get('event')=='end']
        starts=sum(row.get('event')=='start' for row in events)
        outcome='unfinished' if not ends or starts!=len(ends) else 'passed' if all(row.get('outcome')=='passed' for row in ends) else 'failed'
        journals={row.get('journal') for row in ends}
        journal=next(iter(journals)) if len(journals)==1 else None
        _,cls,test=case.split('/')
        if cls not in mapping:raise ValueError('no declaring file for '+cls)
        folder=root/mapping[cls]/test
        # The app journal: its file where the run wrote one (older runs), else its rows in the case's app links ('rows').
        name=component(journal.rsplit('/',1)[-1]) if isinstance(journal,str) else None
        journal=None if name is None else name if name.endswith('.rpl.zst') and (folder/name).is_file() else 'rows'
        result.append({'case':case,'folder':str(folder),'journal':journal,'outcome':outcome,'events':events})
    return result


# A host link's transport by the words a report uses for it: this tool's (udp|pipe|none) and the run's transport report
# (mac/transport.py: udp-up/udp-norx = the helper said Udp, fallback = it stayed on ssh's channel). Its untold and refused
# prove no transport.
MODES={'udp':'udp','udp-up':'udp','udp-norx':'udp','pipe':'pipe','fallback':'pipe','none':'none'}


def proof(text):
    result={}
    for line in text.splitlines():
        if not line.strip() or line.lstrip().startswith('#'):continue
        words=line.split()
        modes=[MODES[word] for word in words if word in MODES]
        names=[word for word in words if word.count('/') in (1,2) or re.fullmatch(r'\w+\.\w+',word)]
        if not modes or not names:continue
        if len(modes)!=1 or len(names)!=1:raise ValueError('ambiguous UDP proof line')
        name=names[0].replace('.','/') if '/' not in names[0] else names[0]
        name=name if name.count('/')==2 else 'DispatchTests/'+name
        if name in result and result[name]!=modes[0]:raise ValueError('conflicting transport proof for '+name)
        result[name]=modes[0]
    return result


def admit(observations,mode,rows=False):
    # A host on ssh's channel replays from the ssh part's own records (helper parts/ssh.rs `ssh/...` sections) like any.
    reactors=[v for v in observations.values() if v.get('streams',{}).get('reactor')==1]
    if mode=='pipe':transport='pipe'
    elif mode=='udp' or any(v.get('streams',{}).get('udp')==0 for v in reactors):transport='udp'
    elif mode=='none' or reactors and all(v.get('streams',{}).get('app')==0 for v in reactors):transport='local'
    else:transport='unknown'
    why=[name+': '+str(value.get('error') or 'uncertified capture') for name,value in sorted(observations.items()) if not value.get('complete')]
    if not rows and not any(v.get('layer')=='app' for v in observations.values()):why.append('missing app journal')
    if transport=='udp' and not any(kind==2 and all(v.get('operations',{}).get(stream,{}).get(op,0)>0 for op in ('read','write'))
                                  for v in observations.values() for stream,kind in v.get('streams',{}).items()):why.append('missing raw UDP stream')
    if not reactors:why.append('missing reactor pass observations')
    if transport=='unknown':why.append('host link has no UDP proof')
    return transport,why


def udp(outcomes):
    """A UDP case's raw transport ran in replay: some reactor replayed its UDP link on the recorded datagrams (every one
    it wrote the same: udp_replayed true) and none carried UDP that was not recorded (false); null: no UDP of its own."""
    return any(row.get('udp_replayed') is True for row in outcomes) and not any(row.get('udp_replayed') is False for row in outcomes)


def total(rows):
    status=Counter(row['status'] for row in rows)
    modes=Counter(row['transport'] for row in rows)
    return {**{name:status[name] for name in ('passed','diverged','not replayable')},'sum':len(rows),**{name:modes[name] for name in ('udp','local','pipe','unknown') if modes[name]}}


def summary(reader,path):
    process=subprocess.run([str(reader),'summary',str(path)],capture_output=True,timeout=60)
    rows=[json.loads(line) for line in process.stdout.splitlines() if line.strip()]
    if rows and rows[-1].get('type')=='summary':return rows[-1]
    return {'complete':False,'error':process.stderr.decode(errors='replace').strip() or 'reader returned no container report','streams':{}}


def companions(runtime):
    """The files beside a capture: its folder's, or for a host's collected tree (<host>/<sha256>/<name>, listed in
    <host>/collection.json: the collector keeps each remote file in a folder of its own) every file of that host."""
    host=runtime.parent.parent
    if (host/'collection.json').is_file():return [p for d in host.iterdir() if d.is_dir() for p in d.iterdir()]
    return list(runtime.parent.iterdir())


def replay(worker,folder,runtime,work):
    match=re.fullmatch(r'reactor-(\d+)-(\d+)\.rpl\.zst',runtime.name)
    if not match:return {'status':'not replayable','reason':'reactor filename has no companion identity'}
    pid,serial=match.groups()
    beside=companions(runtime)
    systems=sorted(p for p in beside if re.fullmatch(r'(?:helper|system)-'+pid+r'-\d+\.rpl\.zst',p.name))
    source=next((p for p in beside if p.name==f'files-{pid}-{serial}.rpl.zst'),None)
    if len(systems)!=1:return {'status':'not replayable','reason':'missing or ambiguous System companion for '+runtime.name}
    work.mkdir()
    (work/'home').mkdir()
    env=dict(HOME=str(work/'home'),PATH='/usr/bin:/bin',TMPDIR=str(work),SHELL='/bin/sh',
             DISPATCH_REPLAY=str(systems[0]),DISPATCH_REPLAY_COMPLETE=str(work/'complete'),
             DISPATCH_REPLAY_EXACT='1',DISPATCH_REPLAY_DIAGNOSTICS=str(work/'diagnostics'))
    # The files part's own capture file: only helpers before its rows went into the reactor capture have one (the udp-13
    # corpus); without one the worker takes them from the reactor capture. This bridge goes once the baseline is past it.
    command=[str(worker),'--case',str(runtime),str(source) if source else '-',str(work/'files')]
    if sys.platform=='linux':
        # A replayed helper must never touch this host: in its own mount namespace /tmp is the work directory's (the
        # recorded HOME of a test run lives there), the caller's ids kept.
        (work/'tmp').mkdir()
        inner=f'mount --bind "$0" /tmp && exec unshare --user --map-user={os.getuid()} --map-group={os.getgid()} -- "$@"'
        command=['unshare','--user','--map-root-user','--mount','--','sh','-c',inner,str(work/'tmp')]+command
    with (work/'stdout').open('xb') as out,(work/'stderr').open('xb') as err:
        try:status=subprocess.run(command,cwd=work,env=env,stdout=out,stderr=err,timeout=60).returncode
        except subprocess.TimeoutExpired:return {'status':'diverged','reason':'helper replay exceeded its time bound','runtime':str(runtime.relative_to(folder)),'evidence':str(work)}
    lines=(work/'stdout').read_text().splitlines()
    try:result=json.loads(lines[-1])
    except (IndexError,ValueError):result={'status':'diverged','reason':'helper exited without a replay result'}
    if result.get('status')=='passed' and (status!=0 or not (work/'complete').is_file()):result={'status':'diverged','reason':'helper returned no certified completion'}
    if result.get('status') not in ('passed','diverged','not replayable'):result={'status':'diverged','reason':'unknown helper replay status'}
    result.update(runtime=str(runtime.relative_to(folder)),evidence=str(work))
    record=re.search(r'record[ =](\d+)',result.get('reason',''))
    if record:result['record']=int(record[1])
    return result


def gate(case,mode,reader,worker,work):
    result={'case':case['case'],'transport':mode or 'unknown'}
    folder=Path(case['folder'])
    try:
        before=inventory(folder)
        observations={str(path.relative_to(folder)):summary(reader,path) for path in files(folder) if path.name.endswith('.rpl.zst')}
        transport,why=admit(observations,mode,case['journal']=='rows')
        result['transport']=transport
        journal=observations.get(case['journal']) if case['journal'] else None
        if case['journal']!='rows' and (journal is None or journal.get('layer')!='app'):why.append('case outcome has no matching app journal')
        if why:return dict(result,status='not replayable',reason='; '.join(why))
        outcomes=[]
        for name,value in sorted(observations.items()):
            if value.get('streams',{}).get('reactor')==1:
                index=len(outcomes)
                outcomes.append(replay(worker,folder,folder/name,work/str(index)))
        if inventory(folder)!=before:return dict(result,status='not replayable',reason='source capture changed during replay',helpers=outcomes)
        status='diverged' if any(row['status']=='diverged' for row in outcomes) else 'not replayable' if any(row['status']=='not replayable' for row in outcomes) else 'passed'
        if status=='passed' and transport=='udp' and not udp(outcomes):
            return dict(result,status='not replayable',reason='helper frames matched; raw UDP transport was not executed',helpers=outcomes)
        failed=next((row for row in outcomes if row['status']!='passed'),{})
        return dict(result,status=status,helpers=outcomes,**{key:failed[key] for key in ('record','reason','runtime') if key in failed})
    except (OSError,ValueError,subprocess.SubprocessError) as error:return dict(result,status='not replayable',reason=str(error))


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('run',type=Path)
    parser.add_argument('--proof',type=Path,help='per-case udp|pipe|none report')
    parser.add_argument('--reader',type=Path,required=True,help='replay binary')
    parser.add_argument('--worker',type=Path,required=True)
    parser.add_argument('--work',type=Path,required=True,help='fresh private evidence directory')
    parser.add_argument('--apply',action='store_true')
    args=parser.parse_args()
    cases=load(args.run)
    modes=proof(args.proof.read_text()) if args.proof else {}
    selected=[case for case in cases if case['outcome']=='passed']
    if not args.apply:
        for case in cases:print(json.dumps({'case':case['case'],'outcome':case['outcome'],'transport':modes.get(case['case']),'action':'helper replay' if case['outcome']=='passed' else 'debug capture'},sort_keys=True))
        return 0
    work=args.work.absolute()
    root=args.run.absolute()
    if work==root or root in work.parents:raise ValueError('replay evidence must be outside source captures')
    work.mkdir(parents=True)
    rows=[]
    for case in selected:
        key=hashlib.sha256(case['case'].encode()).hexdigest()
        place=work/key
        place.mkdir()
        row=gate(case,modes.get(case['case']),args.reader.resolve(),args.worker.resolve(),place)
        rows.append(row)
        print(json.dumps(row,sort_keys=True),flush=True)
    udp=any(row['transport']=='udp' and row['status']=='passed' for row in rows)
    print(json.dumps({'summary':total(rows),'udp_gate':'passed' if udp else 'failed: no certified UDP case'},sort_keys=True),flush=True)
    eligible=[row for row in rows if row['transport']!='pipe']
    return 1 if not udp or not eligible or any(row['status']!='passed' for row in eligible) else 0


if __name__=='__main__':
    try:raise SystemExit(main())
    except (OSError,ValueError,subprocess.SubprocessError) as error:
        print('helper cases: '+str(error),file=sys.stderr)
        raise SystemExit(2)
