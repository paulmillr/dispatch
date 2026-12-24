#!/usr/bin/env python3
"""Select passed cases for the upstream scrub/store flow. Never rewrites capture values."""
import argparse
from collections import defaultdict
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def digest(path):
    value=hashlib.sha256()
    with path.open('rb') as source:
        for chunk in iter(lambda:source.read(1 << 20),b''):value.update(chunk)
    return value.hexdigest()


def files(root):
    if any(p.is_symlink() for p in (root,*root.parents)) or not root.is_dir():raise ValueError('not a regular directory: '+str(root))
    for folder,dirs,names in os.walk(root,followlinks=False):
        dirs.sort();names.sort()
        for name in dirs+names:
            path=Path(folder)/name
            if path.is_symlink() or not (path.is_file() or path.is_dir()):
                raise ValueError('not a regular entry: '+str(path))
        for name in names:yield Path(folder)/name


def inventory(root):
    return {str(p.relative_to(root)):digest(p) for p in files(root)}


def component(value):
    if not isinstance(value,str) or not value or value in ('.','..') or any(c in value for c in ('/','\\','\0')):
        raise ValueError('unsafe path component')
    return value


def create(path):
    path.parent.mkdir(parents=True,exist_ok=True)
    return os.fdopen(os.open(path,os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o600),'wb')


def emit(stream,value):
    stream.write((json.dumps(value,sort_keys=True,ensure_ascii=False)+'\n').encode())


def select(source,target,apply):
    source,target=Path(source).absolute(),Path(target).absolute()
    if source==target or source in target.parents or target in source.parents:
        raise ValueError('run and destination must be separate trees')
    if any(p.is_symlink() for path in (source,target) for p in (path,*path.parents)):raise ValueError('symlink root')
    originals={}
    for name in ('tests.json','cases.jsonl'):
        p=source/name
        if p.is_symlink() or not p.is_file():raise ValueError('missing regular '+name)
        originals[name]=p.read_bytes()
    mapping=json.loads(originals['tests.json'])
    if not isinstance(mapping,dict):raise ValueError('tests.json is not an object')
    for cls,file in mapping.items():component(cls);component(file)
    events=[json.loads(line) for line in originals['cases.jsonl'].splitlines() if line.strip()]
    cases=defaultdict(list)
    for event in events:
        if not isinstance(event,dict):raise ValueError('case event is not an object')
        if event.get('event') in ('start','end'):
            case=event.get('case')
            if not isinstance(case,str) or len(case.split('/'))!=3:raise ValueError('invalid case identifier')
            for part in case.split('/'):component(part)
            cases[case].append(event)
    passed=[];excluded=[];chosen={};copied={};paths={}
    for case,rows in sorted(cases.items()):
        ends=[v for v in rows if v['event']=='end'];starts=sum(v['event']=='start' for v in rows)
        reason='unfinished' if not ends or (starts and starts!=len(ends)) else 'not passed' if any(v.get('outcome')!='passed' for v in ends) else None
        if reason:excluded.append({'case':case,'reason':reason});continue
        _,cls,test=case.split('/');file=mapping.get(cls)
        if file is None:raise ValueError('no declaring file for '+cls)
        journals={v.get('journal') for v in ends}
        if len(journals)!=1 or not isinstance(next(iter(journals)),str):raise ValueError('ambiguous journal for '+case)
        # The case's app journal: a file of its own (older runs), or the case's folder, whose app links hold its rows.
        name=next(iter(journals)).rsplit('/',1)[-1]
        journal=component(name) if name.endswith('.rpl.zst') else None
        folder=source/file/test;relative=str(Path(file)/test)
        if relative in paths:raise ValueError('cases share a destination: '+relative)
        paths[relative]=case
        for path in files(folder):
            if path.name.endswith('.rpl.zst') or path.name=='collection.json':
                copied[str(path.relative_to(source))]=path
        links=[name for name in copied if name.startswith(relative+'/link-') and name.endswith('-0.rpl.zst')]
        if (str(Path(relative)/journal) not in copied) if journal else not links:raise ValueError('missing journal for '+case)
        chosen[cls]=file;passed.append(case)
    metadata={'tests.json':(json.dumps(chosen,sort_keys=True,indent=2,ensure_ascii=False)+'\n').encode(),
              'cases.jsonl':''.join(json.dumps(v,sort_keys=True,ensure_ascii=False)+'\n' for v in events if v.get('case') in passed).encode()}
    expected={name:hashlib.sha256(value).hexdigest() for name,value in metadata.items()}
    expected.update({name:digest(path) for name,path in copied.items()})
    manifest={'passed':passed,'files':expected,
              'source':{name:hashlib.sha256(value).hexdigest() for name,value in originals.items()}}
    metadata['manifest.json']=(json.dumps(manifest,sort_keys=True,indent=2,ensure_ascii=False)+'\n').encode()
    expected['manifest.json']=hashlib.sha256(metadata['manifest.json']).hexdigest()
    sums=[]
    for name,sha in sorted(expected.items()):
        escaped=name.replace('\\','\\\\').replace('\n','\\n').replace('\r','\\r')
        sums.append(('\\' if escaped!=name else '')+sha+'  '+escaped+'\n')
    metadata['SHA256SUMS']=''.join(sums).encode()
    expected['SHA256SUMS']=hashlib.sha256(metadata['SHA256SUMS']).hexdigest()
    existing=target.exists()
    if existing and inventory(target)!=expected:raise ValueError('destination conflicts with selected run')
    result={'passed':passed,'excluded':excluded,'files':expected,'applied':apply,'existing':existing}
    if not apply or existing:return result
    target.parent.mkdir(parents=True,exist_ok=True)
    work=Path(tempfile.mkdtemp(prefix='.capture-store-',dir=target.parent))
    try:
        for name,path in copied.items():
            dest=work/name;dest.parent.mkdir(parents=True,exist_ok=True)
            shutil.copyfile(path,dest);dest.chmod(0o600)
            if digest(path)!=expected[name]:raise ValueError('source changed: '+name)
        for name,value in metadata.items():
            with create(work/name) as output:output.write(value)
        if inventory(work)!=expected or any((source/n).read_bytes()!=v for n,v in originals.items()):
            raise ValueError('source changed during selection')
        if target.exists():raise ValueError('destination appeared during selection')
        work.rename(target)
    finally:
        if work.exists():shutil.rmtree(work)
    return result


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    sub=parser.add_subparsers(dest='mode',required=True)
    command=sub.add_parser('select');command.add_argument('source',type=Path);command.add_argument('target',type=Path)
    command.add_argument('--apply',action='store_true',help='Create the selected tree; otherwise only print the plan')
    args=parser.parse_args()
    try:
        result=select(args.source,args.target,args.apply)
        print(json.dumps(result,sort_keys=True))
        return 0
    except (OSError,ValueError,subprocess.SubprocessError) as error:
        print('capture store: '+str(error),file=sys.stderr);return 1


if __name__=='__main__':raise SystemExit(main())
