#!/usr/bin/env python3
"""Compare capture timings. Reads only; writes Markdown (or --json) to stdout, never capture payloads.

python3 helper/captures/latency.py NEW OLD --reader BUILD/capture --old-reader OLD_HELPER [--map ALIASES.json]
Aliases are {new_command: [old_command, ...]}; absent entries match the exact command name.
An empty list marks a changed command phase as incomparable.
"""
import argparse,collections,json,re,statistics,subprocess,sys,threading
from pathlib import Path


def stream(command):
    """Bound each decoder without retaining its expanded output."""
    with subprocess.Popen(command,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True) as process:
        timer=threading.Timer(60,process.kill);timer.daemon=True;timer.start()
        try:
            yield from process.stdout
            error=process.stderr.read();status=process.wait()
            if status:raise ValueError(f'decoder exit {status}: {error[:500].strip()}')
        finally:
            timer.cancel()
            if process.poll() is None:process.kill();process.wait()


def old(lines):
    """Historical inspect format: record indices, milliseconds, section, operation, decoded frames."""
    header=next(lines,'');app=header.startswith('App ')
    if not app and not header.startswith('Native '):raise ValueError('unrecognized historical capture header')
    prefix=re.compile(r'^(\d+) (\d+)\.(\d+) (\S+) (\S+)(.*)$')
    frame=re.compile(r'^(request|response|cancel) (\d+)(?: (.*))?$')
    pending={};calls=[];steps=[];first=last=None;records=0;stdio=None;complete=False
    for line in lines:
        if line.rstrip()=='complete':complete=True;continue
        match=prefix.match(line)
        if not match:continue
        index,whole,fraction,section,op,tail=match.groups();index=int(index)
        quantum=10**(6-len(fraction));clock=int(whole)*1_000_000+int(fraction)*quantum
        if first is None:first=clock
        last=clock;records=max(records,index+1)
        if app and op=='in.result' and 'mark:' in tail:
            at=re.search(r'at: "([^"]+)"',tail)
            if at:steps.append(dict(record=index,clock=clock,at=at[1]))
        if app:
            if op not in ['out.wire','in.read']:continue
            incoming=op=='out.wire';section=section
            body=tail.strip().removeprefix('-> ')
        else:
            if op=='stdio':
                descriptors=re.search(r'\{read: (\d+), write: (\d+)\}',tail)
                if descriptors:stdio=tuple(map(int,descriptors.groups()))
            if stdio is None or op not in ['read','write']:continue
            fd=re.search(r'\bfd: (\d+)',tail)
            if not fd or int(fd[1])!=stdio[op=='write']:continue
            incoming=op=='read';section='stdio';_,separator,body=tail.partition(' -> ')
            if not separator:continue
        match=frame.match(body)
        if not match:continue
        kind,call,body=match.groups();call=int(call);key=(section,incoming,call)
        if body and re.fullmatch(r'continues \(\d+ of \d+ bytes\)(?: seq=\d+)?(?: error=-?\d+)?',body):continue
        if kind=='request':
            if key in pending:raise ValueError(f'duplicate historical call at record {index}')
            pending[key]=dict(metric='call',record=index,result=None,clock=clock,ns=None,stream=section,direction='in' if incoming else 'out',route=0,call=call,command=body.split(' ',1)[0] if body else '?',status='unfinished',quantum=quantum)
        elif kind=='response':
            request=pending.pop((section,not incoming,call),None)
            if request:
                if clock<request['clock']:raise ValueError(f'clock went backwards at record {index}')
                calls.append(dict(request,result=index,ns=clock-request['clock'],status='error' if body and body.startswith('{error:') else 'ok'))
        else:
            request=pending.pop(key,None)
            if request:calls.append(dict(request,status='cancelled'))
    if not complete:raise ValueError('historical capture has no certified completion')
    calls.extend(pending.values())
    return dict(first=first,last=last,records=records,steps=steps,calls=calls,complete=True)


def collect(root,reader,historical):
    calls=[];journals=[];files=[];errors=[]
    paths=sorted(root.rglob('*.rpl.zst'))
    for number,path in enumerate(paths):
        relative=str(path.relative_to(root));test=str(path.parent.relative_to(root))
        try:
            header=subprocess.run([str(historical),'capture','inspect',str(path),'--limit','0'],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,timeout=60,check=True).stdout.splitlines()[0]
            if header=='Native wire 0000000000000000':
                rows=[json.loads(line) for line in stream([str(reader),'--latency',str(path)])]
                calls.extend(dict(row,path=relative,test=test,quantum=0,boundary="link") for row in rows)
            elif header.startswith('App ') or header.startswith('Native ') and reader is None:
                result=old(stream([str(historical),'capture','inspect',str(path)]))
                if header.startswith('App '):
                    journals.append(dict(path=relative,test=test,ns=result['last']-result['first'] if result['first'] is not None else None,first=result['first'],last=result['last'],records=result['records'],steps=result['steps']))
                if reader is None:calls.extend(dict(row,path=relative,test=test,boundary='app' if header.startswith('App ') else 'helper') for row in result['calls'])
            files.append(dict(path=relative,header=header))
        except (ValueError,IndexError,subprocess.SubprocessError,OSError) as error:
            errors.append(dict(path=relative,error=str(error)))
        if number%100==0:print(f'{root.name}: {number}/{len(paths)}',file=sys.stderr,flush=True)
    return dict(calls=calls,journals=journals,files=files,errors=errors)


def compare(new,previous,journals,aliases):
    groups=collections.defaultdict(list);baselines=collections.defaultdict(list)
    for row in previous:
        if row['metric']=='call' and row['ns'] is not None and row['direction']=='in':baselines[row['test'],row['command'],row['status']].append(row)
    for row in new:
        if row['metric']=='call' and row['ns'] is not None and row['direction']=='in' and row['test']!='.':groups[row['test'],row['command'],row['status']].append(row)
    calls=[];unmatched=[]
    for (test,command,status),rows in sorted(groups.items()):
        names=aliases.get(command,[command]);available=[r for name in names for r in baselines[test,name,status]]
        helper=[r for r in available if r.get('boundary','helper')=='helper'];before=helper or available
        if not before:unmatched.append(dict(test=test,command=command,status=status,new_n=len(rows)));continue
        a=statistics.median(r['ns'] for r in before);b=statistics.median(r['ns'] for r in rows);quantum=max(r.get('quantum',0) for r in before)
        calls.append(dict(test=test,command=command,old_commands=names,status=status,old_ns=a,new_ns=b,delta_ns=b-a,old_n=len(before),new_n=len(rows),quantum=quantum,slower=(b-max(r.get('quantum',0) for r in rows))*10>(a+quantum)*11,records=rows,old_records=before))
    kinds=[]
    for command in sorted({r['command'] for r in calls}):
        rows=[r for r in calls if r['command']==command and r['status']=='ok']
        ratios=[r['new_ns']/(r['old_ns']+r['quantum']) for r in rows if r['old_ns']+r['quantum']>0]
        if rows:kinds.append(dict(command=command,tests=len(rows),slower=sum(r['slower'] for r in rows),median_ratio=statistics.median(ratios) if ratios else None,median_delta_ns=statistics.median(r['delta_ns'] for r in rows)))
    spans=collections.defaultdict(dict)
    for row in journals:spans[row['test']][row['corpus']]=row
    tests=[]
    for test,rows in sorted(spans.items()):
        if rows.keys()>={'new','old'} and rows['new']['ns'] is not None and rows['old']['ns'] is not None:
            a=rows['old']['ns'];b=rows['new']['ns']
            # Historical inspect prints milliseconds with three decimals: both spans have microsecond uncertainty.
            tests.append(dict(test=test,old_ns=a,new_ns=b,delta_ns=b-a,slower=(b-1000)*10>(a+1000)*11,new=rows['new'],old=rows['old']))
    return dict(calls=calls,kinds=kinds,tests=tests,unmatched=unmatched,inputs=[r for r in new if r['metric']=='input'],unmatched_tests={name:sorted(test for test,rows in spans.items() if name in rows and len(rows)==1) for name in ['new','old']})


def markdown(report):
    def ms(value):return f'{value/1_000_000:.6f}'
    def records(rows):return '; '.join(f"{r.get('boundary','helper')}:{Path(r['path']).name}#{r['record']}→{r['result']} ({ms(r['ns'])} ms)" for r in rows)
    calls=sorted((r for r in report['calls'] if r['slower']),key=lambda r:-r['delta_ns'])
    tests=sorted((r for r in report['tests'] if r['slower']),key=lambda r:-r['delta_ns'])
    yield '# Capture latency comparison\n'
    yield f"{len(tests)}/{len(report['tests'])} matched test journal spans and {len(calls)}/{len(report['calls'])} matched test/call/status groups are more than10% longer.\n"
    yield 'Durations come from recorded clocks. Test duration is the App journal first-to-last record span, not XCTest wall time. Each test has one recorded run; call rows show sample counts and medians.\n'
    yield 'New call timing ends when the helper selects its queued reply. Old helper I/O ends at its write; old App timing includes transport and scheduling. The JSON report identifies each baseline. These boundary differences and changed call counts must be considered when investigating an increase.\n'
    yield 'The10% threshold includes the historical clock resolution as uncertainty. Alias mappings describe logical caller actions; they do not assert identical wire values or work phases. Unmatched commands remain unmeasured. Literal-input rows require new matching screen content on the same route/object; controls, absent echoes and replaced panes have no measured effect.\n'
    if 'coverage' in report:yield f"Coverage: {json.dumps(report['coverage'],sort_keys=True)}\n"
    yield '\n## Call kinds\n\n| Kind | Matched tests | Slower tests | Median ratio | Median added ms |\n|---|---:|---:|---:|---:|'
    for r in report['kinds']:yield f"| {r['command']} | {r['tests']} | {r['slower']} | {r['median_ratio']:.3f} | {ms(r['median_delta_ns'])} |" if r['median_ratio'] is not None else f"| {r['command']} | {r['tests']} | {r['slower']} | below clock resolution | {ms(r['median_delta_ns'])} |"
    yield '\n## Slower test spans\n\n| Test | Old ms | New ms | Added ms | Old records | New records |\n|---|---:|---:|---:|---|---|'
    for r in tests:yield f"| {r['test']} | {ms(r['old_ns'])} | {ms(r['new_ns'])} | {ms(r['delta_ns'])} | {Path(r['old']['path']).name}#0→{r['old']['records']-1} | {Path(r['new']['path']).name}#0→{r['new']['records']-1} |"
    yield '\n## Slower calls\n\n| Test / kind / status | Old median ms (n) | New median ms (n) | Added ms | New records | Old records |\n|---|---:|---:|---:|---|---|'
    for r in calls:yield f"| {r['test']} / {r['command']} / {r['status']} | {ms(r['old_ns'])} ({r['old_n']}) | {ms(r['new_ns'])} ({r['new_n']}) | {ms(r['delta_ns'])} | {records(r['records'])} | {records(r['old_records'])} |"
    yield '\n## Input to visible state\n\nOld recordings have no pty.state boundary. No ratio against raw terminal bytes is presented as a screen latency comparison.\n\n| Test / kind | Input record | First visible state | ms |\n|---|---|---|---:|'
    for r in report['inputs']:
        if r['status']=='visible':yield f"| {r['test']} / {r['command']} | {Path(r['path']).name}#{r['record']} | #{r['result']} | {ms(r['ns'])} |"
    yield f"\nInput observation status counts: {dict(collections.Counter(r['status'] for r in report['inputs']))}.\n"
    yield '\n## Calls without a matching baseline\n\n| Test | Kind / status | New count |\n|---|---|---:|'
    for r in report['unmatched']:yield f"| {r['test']} | {r['command']} / {r['status']} | {r['new_n']} |"
    yield '\nUnmatched test journals: '+json.dumps(report.get('unmatched_tests',{}),sort_keys=True)+'\n'
    if report.get('errors'):
        yield '\n## Unreadable captures\n'
        for r in report['errors']:yield f"- {r['corpus']}/{r['path']}: {r['error'].splitlines()[0]}"


def main():
    parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('new',type=Path);parser.add_argument('old',type=Path)
    parser.add_argument('--reader',type=Path,required=True);parser.add_argument('--old-reader',type=Path,required=True);parser.add_argument('--map',type=Path);parser.add_argument('--json',action='store_true');args=parser.parse_args()
    aliases=json.loads(args.map.read_text()) if args.map else {}
    if not isinstance(aliases,dict) or any(not isinstance(k,str) or not isinstance(v,list) or any(not isinstance(s,str) for s in v) or len(set(v))!=len(v) for k,v in aliases.items()):parser.error('--map needs {new_command: [old_command, ...]}')
    new=collect(args.new,args.reader,args.old_reader);before=collect(args.old,None,args.old_reader)
    journals=[dict(row,corpus=name) for name,data in [('new',new),('old',before)] for row in data['journals']]
    report=compare(new['calls'],before['calls'],journals,aliases)
    report['coverage']={name:dict(files=len(data['files']),errors=len(data['errors']),journals=len(data['journals']),observations=len(data['calls'])) for name,data in [('new',new),('old',before)]}
    report['errors']=[dict(row,corpus=name) for name,data in [('new',new),('old',before)] for row in data['errors']]
    if args.json:json.dump(report,sys.stdout,indent=2);print()
    else:print('\n'.join(markdown(report)))

if __name__=='__main__':main()
