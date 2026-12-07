#!/usr/bin/env python3
"""Show capture records around an assertion, keeping unrelated clock origins explicit."""
import argparse
from collections import deque
import hashlib
import heapq
import json
from pathlib import Path
import subprocess
import sys
sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
from cases import component,files,inventory,load


def relative(value):
    if not isinstance(value,str) or value.startswith('/'):raise ValueError('anchor must name a relative capture path')
    for part in value.split('/'):component(part)
    return value


def locate(case,explicit):
    if explicit:
        path,separator,record=explicit.rpartition('@')
        if not separator or not record.isdecimal():raise ValueError('anchor is FILE@RECORD with a nonnegative record')
        return {'file':relative(path),'record':int(record),'source':'provided'}
    for event in case['events']:
        if event.get('event') not in ('failure','assertion'):continue
        record=event.get('record')
        if type(record) is int and record>=0:
            path=event.get('capture') or case['journal']
            return {'file':relative(path),'record':record,'source':'assertion'}
    raise ValueError('first assertion was not recorded; supply --anchor FILE@RECORD')


def combine(groups,anchor,offsets,limit):
    timeline=[];unaligned=[];captures=[];count=0
    for name,group in groups:
        captures.append({'file':name,**{k:v for k,v in group.items() if k!='rows'}})
        if name!=anchor['file'] and name not in offsets:
            unaligned.append({'file':name,'rows':group['rows'],'placement':'tail; clock relation to assertion is unknown'})
            continue
        offset=offsets.get(name,{'offset_ns':0})
        for row in group['rows']:
            value={'file':name,**row,'relative_ns':row['clock']+offset['offset_ns']-anchor['clock'],
                   'alignment':'anchor' if name==anchor['file'] else 'provided'}
            if name!=anchor['file']:value['basis']=offset['basis']
            timeline.append(value)
        count+=len(group['rows'])
        timeline=heapq.nsmallest(limit,timeline,key=lambda r:(abs(r['relative_ns']),r['relative_ns'],r['file'],r['record']))
    timeline.sort(key=lambda r:(r['relative_ns'],r['file'],r['record']))
    return {'anchor':anchor,'timeline':timeline,'unaligned':unaligned,'captures':captures,'omitted':count-len(timeline)}


def decode(reader,path,work,options):
    key=hashlib.sha256((str(path)+' '.join(map(str,options))).encode()).hexdigest()
    output=work/(key+'.jsonl')
    with output.open('xb') as out,(work/(key+'.stderr')).open('xb') as err:
        subprocess.run([str(reader),*map(str,options),str(path)] if len(options)==1 else
                       [str(reader),str(options[0]),str(path),*map(str,options[1:])],stdout=out,stderr=err,timeout=60)
    return output


def entries(path):
    with path.open() as source:
        for line in source:
            row=json.loads(line)
            if row.get('type')=='record':yield row


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('run',type=Path)
    parser.add_argument('case')
    parser.add_argument('--reader',type=Path,required=True)
    parser.add_argument('--anchor',help='relative capture path@record when the first assertion was not recorded')
    parser.add_argument('--offsets',type=Path,help='JSON {capture: {offset_ns, basis}} supplied clock calibration')
    parser.add_argument('--window-ns',type=int,default=2_000_000_000)
    parser.add_argument('--rows',type=int,default=80)
    parser.add_argument('--work',type=Path,required=True)
    parser.add_argument('--apply',action='store_true')
    args=parser.parse_args()
    if args.rows<1 or args.window_ns<0:raise ValueError('rows must be positive and window must be nonnegative')
    case=next((row for row in load(args.run) if row['case']==args.case),None)
    if case is None:raise ValueError('case was not recorded')
    anchor=locate(case,args.anchor)
    folder=Path(case['folder'])
    offsets=json.loads(args.offsets.read_text()) if args.offsets else {}
    for name,value in offsets.items():
        relative(name)
        if type(value.get('offset_ns')) is not int or not value.get('basis'):raise ValueError('each supplied offset needs offset_ns and a basis')
    if anchor['file'] in offsets:raise ValueError('the anchor capture defines the clock origin; it cannot have an offset')
    before=inventory(folder)
    names=[name for name in before if name.endswith('.rpl.zst')]
    if anchor['file'] not in names:raise ValueError('anchor capture was not collected')
    if not args.apply:
        print(json.dumps({'anchor':anchor,'captures':sorted(names),'offsets':offsets},sort_keys=True));return 0
    work=args.work.absolute()
    if folder==work or folder in work.parents:raise ValueError('debug evidence must be outside source captures')
    work.mkdir(parents=True)
    reader=args.reader.resolve()
    index=decode(reader,folder/anchor['file'],work,['index'])
    record=next((row for row in entries(index) if row['record']==anchor['record']),None)
    if record is None:raise ValueError('anchor record is not in the readable capture prefix')
    anchor['clock']=record['clock']
    def groups():
        for name in sorted(names):
            aligned=name==anchor['file'] or name in offsets
            center=anchor['clock']-offsets.get(name,{}).get('offset_ns',0)
            if not aligned:
                index=decode(reader,folder/name,work,['index'])
                tail=deque(entries(index),maxlen=1)
                center=tail[0]['clock'] if tail else 0
            output=decode(reader,folder/name,work,['window',max(0,center-args.window_ns),max(0,center+args.window_ns),128])
            report={'complete':False,'error':'reader returned no summary'}
            def rows():
                nonlocal report
                with output.open() as source:
                    for line in source:
                        row=json.loads(line)
                        if row.get('type')=='summary':report=row
                        elif row.get('type')=='record':yield {k:v for k,v in row.items() if k!='type'}
            selected=heapq.nsmallest(args.rows,rows(),key=lambda row:(abs(row['clock']-center),row['record']))
            selected.sort(key=lambda row:(row['clock'],row['record']))
            yield name,{'rows':selected,**{k:report[k] for k in ('complete','error','records','layer','wire') if k in report}}
    result=combine(groups(),anchor,offsets,args.rows)
    if inventory(folder)!=before:raise ValueError('source capture changed during debugging')
    result.update(case=case['case'],outcome=case['outcome'])
    print(json.dumps(result,sort_keys=True))
    return 0


if __name__=='__main__':
    try:raise SystemExit(main())
    except (OSError,ValueError,subprocess.SubprocessError) as error:
        print('replay debug: '+str(error),file=sys.stderr);raise SystemExit(2)
