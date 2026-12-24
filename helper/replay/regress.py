#!/usr/bin/env python3
"""Replay every observed passing case, preserving missing evidence and candidate provenance."""
import argparse
from collections import Counter
from datetime import datetime,timezone
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import shlex
import subprocess

sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import cases


def digest(path):
    with Path(path).open('rb') as stream:return hashlib.file_digest(stream,'sha256').hexdigest()


def source(tree):
    if not (tree/'helper/Cargo.toml').is_file():raise ValueError('candidate is not a protocol helper tree')
    entries={}
    seen=set()
    # The protocol tree and the upstream helper crates it builds on (helper/, beside it), keyed from the tree.
    for folder,dirs,names in (step for top in (tree,tree.parent/'helper') for step in os.walk(top,followlinks=True)):
        real=Path(folder).resolve()
        if real in seen:dirs[:]=[];continue
        seen.add(real)
        dirs[:]=sorted(d for d in dirs if d not in ('target','build','.git','__pycache__','.build'))
        for name in dirs:
            path=Path(folder)/name
            if path.is_symlink():entries[os.path.relpath(path,tree)]={'symlink':os.readlink(path)}
        for name in sorted(names):
            path=Path(folder)/name
            if path.suffix not in ('.rs','.toml','.json','.lock','.c','.h','.py','.swift'):continue
            entries[os.path.relpath(path,tree)]={'sha256':digest(path),'symlink':os.readlink(path)} if path.is_symlink() else digest(path)
    encoded=json.dumps(entries,sort_keys=True,separators=(',',':')).encode()
    return hashlib.sha256(encoded).hexdigest(),entries


def headroom(stat,high,top):
    """Bytes this cgroup can still grow before it is throttled (memory.high, else memory.max): its memory less page
    cache, which the kernel reclaims instead of throttling. None without a limit."""
    limits=[int(value) for value in (high.strip(),top.strip()) if value!='max']
    if not limits:return None
    values=dict(line.split() for line in stat.splitlines() if line.strip())
    return limits[0]-int(values['anon'])-int(values.get('kernel',0))


BUILD=3*1024**3  # the build's own address-space bound (prlimit below)


def hold(locks):
    """An exclusive lock on the first of `locks` that is free, else on the last once it is (a host's build slots, as
    W/agents/cargo-slot.sh takes them); None without locks."""
    for index,path in enumerate(locks):
        held=open(path,'a')
        try:fcntl.flock(held,fcntl.LOCK_EX|(fcntl.LOCK_NB if index<len(locks)-1 else 0));return held
        except BlockingIOError:held.close()


def build(tree,work,target,locks):
    """Build this runner against the requested tree: outputs in work, compiled crates in target (reused: one build at a
    time per target, cargo's own lock). With `locks`, the builds hold one of them (`hold`: a host whose builds share one
    memory budget runs as many at once as it has locks)."""
    group=Path('/sys/fs/cgroup'+Path('/proc/self/cgroup').read_text().strip().split(':')[-1])
    room=headroom(*((group/name).read_text() for name in ('memory.stat','memory.high','memory.max')))
    if room is not None and room<BUILD:raise ValueError('insufficient memory headroom for a bounded helper build')
    root=Path(__file__).resolve().parent
    package=work/'build';package.mkdir()
    (package/'home').mkdir()
    manifest=(root/'Cargo.toml').read_text()
    manifest=manifest.replace('path = "src/',f'path = "{root}/src/')
    manifest+='\n[lib]\npath = '+json.dumps(str(root/'src/lib.rs'))+'\n'
    for name in ('helper','state','ssp','captures','messages','../helper/core'):
        manifest=manifest.replace(f'path = "../{name}"',f'path = "{(tree/name).resolve()}"')
    (package/'Cargo.toml').write_text(manifest)
    home=Path.home()
    env=dict(os.environ,HOME=str(package/'home'),TMPDIR=str(package),
             RUSTUP_HOME=os.environ.get('RUSTUP_HOME',str(home/'.rustup')),
             RUSTUP_AUTO_INSTALL='0',CARGO_HOME=os.environ.get('CARGO_HOME',str(home/'.cargo')),CARGO_BUILD_JOBS='1')
    before=source(tree)[0]
    errors=[];binaries={}
    cores=sorted(os.sched_getaffinity(0))
    held=hold(locks)
    for name,features in [('replay',[]),('replay-worker',['--features','local'])]:
        command=['taskset','-c',','.join(map(str,cores)),'timeout','--kill-after=5s','30m','prlimit',f'--as={BUILD}',
                 'cargo','+1.100.1','build','--offline',f'-j{len(cores)}','--manifest-path',str(package/'Cargo.toml'),
                 '--target-dir',str(target),'--config','profile.dev.debug=0','--bin',name,*features]
        (package/(name+'.command')).write_text(shlex.join(command)+'\n')
        with (package/(name+'.log')).open('xb') as log:status=subprocess.run(command,env=env,cwd=package,stdout=log,stderr=subprocess.STDOUT).returncode
        if status:errors.append(name+' build failed ('+str(status)+'); see '+str(package/(name+'.log')))
        else:binaries[name]=Path(target)/'debug'/name
    if held:held.close()
    if source(tree)[0]!=before:errors.append('candidate source changed during worker build')
    receipt={'tree':before,'worker':digest(binaries['replay-worker'])} if 'replay-worker' in binaries and not errors else None
    if receipt:(package/'receipt.json').write_text(json.dumps(receipt,sort_keys=True)+'\n')
    return binaries,receipt,errors


def against(prior):
    """An earlier evidence directory's runs, proofs, baseline and suite, and the cases that replayed same there."""
    summary=json.loads((prior/'summary.json').read_text())
    rows=[json.loads(line) for line in (prior/'results.jsonl').read_text().splitlines() if line.strip()]
    return summary['runs'],summary['proofs'],summary['baseline'],summary['suite'],{(row['run'],row['case']) for row in rows if row['status']=='same'}


def bind(receipt,tree,worker):
    errors=[]
    if receipt.get('tree')!=tree:errors.append('worker was built against a different helper tree')
    if receipt.get('worker')!=digest(worker):errors.append('worker executable differs from its build receipt')
    return errors


def classify(row):
    result={key:row[key] for key in ('record','runtime','reason') if key in row}
    if row['status']=='passed':return dict(result,status='same')
    if row['status']=='not replayable':return dict(result,status='unreplayable')
    # These exact messages originate only at Oracle::frames' output comparison boundary.
    difference=re.fullmatch(r'capture record (\d+): (?:whole (?:app|ssh|udp) envelope differs|extra (?:app|ssh|udp) envelope)(?: \(.*\))?',row.get('reason',''))
    if difference:return dict(result,status='changed',record=int(difference[1]))
    # The I/O replays' own refusals (core system/file/replay.rs, files source tape, case.rs): a request differs from the next
    # recorded one, a recorded one was never made, or another descriptor layout.
    if re.match(r'(?:capture record \d+: )?(?:invalid file capture: record \S+ on |unconsumed(?: stream)?: |file I/O record \d+: |reactor descriptor layout differs)',row.get('reason','')):
        return dict(result,status='diverged-io')
    return dict(result,status='broke')


def count(rows):
    counts=Counter(row['status'] for row in rows)
    return {**{key:counts[key] for key in STATUSES},'sum':len(rows),'regressions':sum(counts[key] for key in REGRESSIONS),
            'app-recorded':sum(row.get('app')=='recorded' for row in rows)}


def targets(rows):
    """The cases a change touched (not same any more: changed, diverged-io, broke): the landing's targeted Mac run, as
    a `run.py test --tests-from` list."""
    return sorted({row['case'] for row in rows if row['status'] in REGRESSIONS})


# changed: an output differs; diverged-io: the helper's I/O requests differ from the recording (a re-record tells whether its
# outputs changed too); broke: a crash, timeout or unreadable replay.
STATUSES=('same','changed','diverged-io','broke','unreplayable','app-only')
REGRESSIONS=('changed','diverged-io','broke')
# The app journal's record of every helper start (Dispatch/Helper/Helper.swift: the started process's pid, for replay).
START='open.observe.protocol helper'


def journal(reader,folder):
    """The case's app journal as its app links hold it (replay journal): each link's rows and whether the last ends it."""
    process=cases.subprocess.run([str(reader),'journal',str(folder)],capture_output=True,timeout=120)
    rows=[json.loads(line) for line in process.stdout.splitlines() if line.strip()]
    return rows[-1]['links'] if rows and rows[-1].get('type')=='journal' else []


def alone(observations,journals):
    """No helper ran in the case: its folder holds only its complete app journal, which never started one (the caller
    also has no transport proof of a host link)."""
    return len(journals)==1 and all(v.get('layer')=='app' and v.get('complete') for v in observations.values()) and \
        not any(START in ops for ops in journals[0].get('operations',{}).values())


def reasons(rows):
    """Cases per result and reason, the reason's digests, numbers (records, pids) and paths elided so causes group."""
    def cause(text):
        text=re.sub(r'(?<![\w.])[\w.-]*/[^\s;:]*/','…/',text)  # a path's folders (a host's, the collector's digests)
        return re.sub(r'\d+','N',text)
    return Counter((row['status'],cause(row.get('reason','all recorded boundaries matched'))) for row in rows)


def attribute(row,ledger):
    matches=[item for item in ledger if set(row.get('code',[])) & set(item.get('files',[])) and row.get('boundary') in item.get('boundaries',[])]
    return {'landings':[item['id'] for item in matches],'owners':sorted({item['owner'] for item in matches}),
            'accepted':bool(matches) and all(row['case'] in item.get('intended_cases',[]) for item in matches)}


def observe(case,mode,reader,place):
    root=Path(case['folder'])
    observations={}
    errors=[]
    hashes={}
    try:
        before=cases.inventory(root)
        for path in cases.files(root):
            if not path.name.endswith('.rpl.zst'):continue
            name=path.relative_to(root).as_posix()
            hashes[name]=digest(path)
            try:observations[name]=cases.summary(reader,path)
            except (OSError,ValueError,cases.subprocess.SubprocessError) as error:
                observations[name]={'complete':False,'error':str(error),'streams':{}}
        if before!=cases.inventory(root):errors.append('source captures changed during inspection')
    except (OSError,ValueError) as error:errors.append(str(error))
    rows=case['journal']=='rows'
    transport,missing=cases.admit(observations,mode,rows)
    errors.extend(missing)
    journals=[v for name,v in observations.items() if Path(name).name==case['journal'] and v.get('layer')=='app']
    app=journal(reader,root) if rows else None
    if rows and not (app and app[-1]['finish']):errors.append('the app journal did not end as recorded: no system.finish last in its app links')
    if not rows and len(journals)!=1:errors.append('case outcome has no unique matching app journal')
    # Keep record counts, stream operations and completion errors, including zero-byte files.
    facts={'case':case['case'],'folder':case['folder'],'transport':transport,'captures':observations,'sha256':hashes,'missing':errors,
           'alone':not rows and mode in (None,'none') and alone(observations,journals),'app':app}
    (place/'captures.json').write_text(json.dumps(facts,sort_keys=True,indent=2)+'\n')
    return facts


def check(case,mode,reader,worker,place,tool_errors):
    facts=observe(case,mode,reader,place)
    row={'case':case['case'],'transport':facts['transport'],'folder':case['folder'],'evidence':str(place/'captures.json')}
    if facts['alone']:return dict(row,status='app-only',reason='no helper ran: the app journal records no helper start')
    # The app's side (its journal's rows in the case's app links) is replayed by the app itself on a Mac (replay-peer).
    if facts['app'] is not None and not facts['missing']:row['app']='recorded'
    if facts['missing']:return dict(row,status='unreplayable',reason='; '.join(facts['missing']))
    if tool_errors:return dict(row,status='unreplayable',reason='replay infrastructure unavailable: '+'; '.join(tool_errors),infrastructure=True)
    outcomes=[]
    before=cases.inventory(Path(case['folder']))
    for name,value in sorted(facts['captures'].items()):
        if value.get('streams',{}).get('reactor')!=1:continue
        result=cases.replay(worker,Path(case['folder']),Path(case['folder'])/name,place/str(len(outcomes)))
        result=classify(result)|{'capture':name,'udp_replayed':result.get('udp_replayed')}
        outcomes.append(result)
    if before!=cases.inventory(Path(case['folder'])):return dict(row,status='unreplayable',reason='source captures changed during replay',helpers=outcomes)
    status=next((key for key in ('broke','diverged-io','changed','unreplayable') if any(item['status']==key for item in outcomes)),'same')
    failed=next((item for item in outcomes if item['status']==status),{})
    # A matching frame replay alone is insufficient: the raw UDP must have run on its recorded datagrams (cases.udp).
    if status=='same' and facts['transport']=='udp' and not cases.udp(outcomes):
        return dict(row,status='unreplayable',reason='helper frames matched; raw UDP transport was not executed',helpers=outcomes)
    return dict(row,status=status,helpers=outcomes,**{key:failed[key] for key in ('record','runtime','reason','capture') if key in failed})


def markdown(report,rows):
    def cell(value):return str(value).replace('|','\\|').replace('\n',' ')
    counts=report['counts']
    text=['# Helper capture regressions','',f"Updated {report['utc']}; baseline {report['baseline']}; full suite {report['suite']}.",
          f"Candidate: `{report['tree']}`; source SHA256 `{report['tree_hash']}`.",
          f"Observed {report['observed']} cases; {report['passing']} passed; {report['failed']} failed; {report['unfinished']} unfinished.",
          *([f"Only the cases that replayed same in `{report['against']}`."] if report.get('against') else []),
          '**'+' / '.join(f'{key} {counts[key]}' for key in STATUSES)+f" / sum {counts['sum']} passing cases.**",'',
          'Changed cases count as regressions until their landing owner confirms the output change is intended.',
          'Same requires identical outputs at every recorded boundary, consumed I/O, completion receipts and executed UDP. Decoding alone does not pass.',
          'Records are local to their named capture; separate helper clocks do not establish one global first mismatch.','']
    for error in report['errors']:text.append('- **Gate error:** '+cell(error))
    picked=[row for row in rows if row['status'] in REGRESSIONS]
    text+=['','## Targeted run','',f"{len(targets(rows))} cases are not same: `{report['work']}/targets.json` lists them for `run.py test --tests-from`.",'']
    if picked:text+=['| Run / case | Result | Reason |','|---|---|---|']+['| '+' | '.join(map(cell,[row['run']+'/'+row['case'],row['status'],row.get('reason','')]))+' |' for row in picked]
    text+=['','## Reasons','','| Result | Cases | Reason (numbers and paths elided) |','|---|---|---|']
    for (status,reason),n in sorted(reasons(rows).items(),key=lambda item:(STATUSES.index(item[0][0]),-item[1],item[0][1])):
        text.append('| '+' | '.join(map(cell,[status,n,reason]))+' |')
    text+=['', '## Changed cases by landing','']
    changed=[row for row in rows if row['status']=='changed']
    if not changed:text.append('No changed result observed; unreplayable cases provide no equivalence evidence.')
    groups={}
    for row in changed:
        for landing in row['attribution']['landings'] or ['unknown — no causal landing evidence']:groups.setdefault(landing,[]).append(row)
    for landing,items in groups.items():
        text+=['',landing,'','| Case | Capture: first record | Intended by owner |','|---|---|---|']
        for row in items:text.append('| '+' | '.join(map(cell,[row['run']+'/'+row['case'],str(row.get('capture','?'))+':'+str(row.get('record','?')),row['attribution']['accepted']]))+' |')
    text+=['','## Every passing case','','| Run / case | Result | Capture: first record | Reason |','|---|---|---|---|']
    for row in rows:text.append('| '+' | '.join(map(cell,[row['run']+'/'+row['case'],row['status'],str(row.get('capture','—'))+':'+str(row.get('record','—')),row.get('reason','all recorded boundaries matched')]))+' |')
    text+=['',f"Private evidence: `{report['work']}` (selection.json, results.jsonl, summary.json and per-case captures.json).",'']
    return '\n'.join(text)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--run',action='append',default=[],metavar='NAME=ROOT')
    parser.add_argument('--against',type=Path,help='an earlier evidence directory: replay only its same cases, with its runs and proofs')
    parser.add_argument('--target',type=Path,help='cargo target directory for the build (default: inside --work)')
    parser.add_argument('--lock',type=Path,action='append',default=[],help='a build slot: the build holds the first free one, else waits for the last (not the replays)')
    parser.add_argument('--proof',action='append',default=[],metavar='NAME=FILE')
    parser.add_argument('--tree',type=Path,required=True)
    parser.add_argument('--reader',type=Path,help='existing independent decoder; omit to build against candidate')
    parser.add_argument('--worker',type=Path)
    parser.add_argument('--receipt',type=Path)
    parser.add_argument('--landings',type=Path)
    parser.add_argument('--plan',type=Path,help='full split plan with NAME case arrays')
    parser.add_argument('--work',type=Path,required=True)
    parser.add_argument('--baseline')
    parser.add_argument('--suite',type=int)
    parser.add_argument('--apply',action='store_true')
    args=parser.parse_args()
    roots=dict(item.split('=',1) for item in args.run)
    proofs=dict(item.split('=',1) for item in args.proof)
    keep=None
    if args.against:
        if roots or proofs or args.plan:raise ValueError('--against takes its runs, proofs and selection from the earlier result')
        roots,proofs,args.baseline,args.suite,keep=against(args.against.absolute())
    if not roots or args.baseline is None or args.suite is None:raise ValueError('name --run, --baseline and --suite, or --against')
    tree=args.tree.resolve();work=args.work.absolute()
    for root in roots.values():
        path=Path(root).resolve()
        if path==work or path in work.parents:raise ValueError('evidence must be outside the capture tree')
    if tree==work or tree in work.parents:raise ValueError('evidence must be outside the candidate tree')
    if not args.apply:
        print(json.dumps({'runs':roots,'proofs':proofs,'tree':str(tree),'work':str(work),'action':'inspect every passing case and execute only with complete evidence and a bound worker'},sort_keys=True));return 0
    work.mkdir(parents=True,exist_ok=False)
    tree_hash,tree_files=source(tree)
    (work/'tree.json').write_text(json.dumps(tree_files,sort_keys=True,indent=2)+'\n')
    ledger=json.loads(args.landings.read_text()) if args.landings else []
    errors=[];selection=[];rows=[];tool_errors=[]
    if args.reader is None:
        binaries,receipt,build_errors=build(tree,work,(args.target or work/'build/target').absolute(),args.lock)
        args.reader=binaries.get('replay')
        args.worker=binaries.get('replay-worker')
        if args.reader is None:raise ValueError('capture reader build failed; see '+str(work/'build/replay.log'))
        if receipt:
            args.receipt=work/'build/receipt.json'
        tool_errors.extend(build_errors)
    if args.worker is None or args.receipt is None:tool_errors.append('no helper worker built and bound to candidate tree')
    else:tool_errors.extend(bind(json.loads(args.receipt.read_text()),tree_hash,args.worker.resolve()))
    for label,path in roots.items():
        try:
            loaded=cases.load(path)
            metadata={name:digest(Path(path)/name) for name in ('tests.json','cases.jsonl')}
            modes=cases.proof(Path(proofs[label]).read_text()) if label in proofs else {}
            if label not in proofs:errors.append(label+': missing per-case UDP proof report')
        except (OSError,ValueError) as error:
            errors.append(label+': '+str(error));continue
        for case in loaded:
            selection.append(dict(case,run=label,metadata=metadata))
            if case['outcome']!='passed' or keep is not None and (label,case['case']) not in keep:continue
            place=work/hashlib.sha256((label+'/'+case['case']).encode()).hexdigest();place.mkdir()
            try:row=check(case,modes.get(case['case']),args.reader.resolve(),args.worker.resolve() if args.worker else None,place,tool_errors)
            except (OSError,ValueError,cases.subprocess.SubprocessError) as error:
                row={'case':case['case'],'transport':modes.get(case['case'],'unknown'),'status':'unreplayable','reason':'capture inspection failed: '+str(error),'folder':case['folder']}
            row.update(run=label)
            row['attribution']=attribute(row,ledger) if row['status']=='changed' else None
            rows.append(row)
            with (work/'results.jsonl').open('a') as out:out.write(json.dumps(row,sort_keys=True)+'\n')
            print(json.dumps({'run':label,'case':row['case'],'status':row['status']}),flush=True)
        if any(digest(Path(path)/name)!=value for name,value in metadata.items()):errors.append(label+': run outcome metadata changed during gate')
    if source(tree)[0]!=tree_hash:errors.append('candidate source changed during gate; results do not qualify this tree')
    errors.extend(tool_errors)
    if args.plan:
        plan=json.loads(args.plan.read_text())
        expected={(label,case) for label in roots for case in plan.get(label,[])}
        actual={(row['run'],row['case']) for row in selection}
        absent=sorted(expected-actual)
        (work/'unobserved.json').write_text(json.dumps(absent,indent=2)+'\n')
        if absent:errors.append(str(len(absent))+' planned cases have no collected outcome; see unobserved.json')
        if actual-expected:errors.append(str(len(actual-expected))+' observed cases are absent from split plan')
    if keep is not None and keep-{(row['run'],row['case']) for row in rows}:
        errors.append(str(len(keep-{(row['run'],row['case']) for row in rows}))+' cases of the earlier result were not replayed')
    outcomes=Counter(row['outcome'] for row in selection)
    report={'utc':datetime.now(timezone.utc).isoformat(),'baseline':args.baseline,'suite':args.suite,'tree':str(tree),'tree_hash':tree_hash,
            'work':str(work),'observed':len(selection),'passing':outcomes['passed'],'failed':outcomes['failed'],'unfinished':outcomes['unfinished'],
            'counts':count(rows),'errors':errors,'runs':roots,'proofs':proofs,'worker':str(args.worker) if args.worker else None,'landings':ledger,
            'against':str(args.against) if args.against else None}
    (work/'selection.json').write_text(json.dumps(selection,sort_keys=True,indent=2)+'\n')
    (work/'summary.json').write_text(json.dumps(report,sort_keys=True,indent=2)+'\n')
    (work/'targets.json').write_text(json.dumps(targets(rows),indent=0)+'\n')
    (work/'regress.md').write_text(markdown(report,rows))
    print(json.dumps(report,sort_keys=True))
    # A full run certifies UDP too; a check against an earlier result asks only that what was same stays same.
    certified=keep is not None or any(row['transport']=='udp' for row in rows)
    return 0 if rows and not errors and all(row['status'] in ('same','app-only') for row in rows) and certified else 1

if __name__=='__main__':
    try:raise SystemExit(main())
    except (OSError,ValueError,cases.subprocess.SubprocessError) as error:
        print('helper regress: '+str(error),file=sys.stderr);raise SystemExit(2)
