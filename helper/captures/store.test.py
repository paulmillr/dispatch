"""The two store steps preserve captures and leave privacy decisions to review."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT=Path(__file__).resolve().parent
sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
spec=importlib.util.spec_from_file_location('store',ROOT/'store.py')
store=importlib.util.module_from_spec(spec);spec.loader.exec_module(store)
NATIVE=bytes(range(256))*64  # opaque content: selection/checksums do not decode captures
APP=json.dumps({"journal":"generated payload"}).encode()

def tree(root):
    return {str(p.relative_to(root)):p.read_bytes() for p in sorted(root.rglob('*')) if p.is_file()}

class Store(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR',os.getcwd()))
        self.addCleanup(self.temp.cleanup);self.root=Path(self.temp.name)
        self.run=self.root/'run';self.run.mkdir();self.dest=self.root/'selected'
        self.mapping={'Passing':'CaseFile','Failing':'OtherFile','Skipped':'OtherFile','Unfinished':'OtherFile'}
        (self.run/'tests.json').write_text(json.dumps(self.mapping))
        self.events=[]
        for cls,outcome in [('Passing','passed'),('Failing','failed'),('Skipped','skipped'),('Unfinished',None)]:
            case='DispatchTests/'+cls+'/testExample';self.events.append({'case':case,'event':'start','time':1})
            folder=self.run/self.mapping[cls]/'testExample'
            folder.mkdir(parents=True,exist_ok=True)
            if outcome:
                self.events.append({'case':case,'event':'end','time':2,'outcome':outcome,'journal':'/virtual/checkout/build/captures/'+self.mapping[cls]+'/testExample/JOURNAL.rpl.zst'})
            (folder/'JOURNAL.rpl.zst').write_bytes(APP)
        folder=self.run/'CaseFile/testExample';(folder/'link-1-0.rpl.zst').write_bytes(NATIVE)
        (folder/'link-2-0.rpl.zst').write_bytes(b'')
        (folder/'remote').mkdir();(folder/'remote/collection.json').write_text('{"files":{},"platform":"linux"}\n')
        (folder/'debug.txt').write_text('diagnostic; not a capture')
        self.write()

    def write(self):
        (self.run/'cases.jsonl').write_text(''.join(json.dumps(v)+'\n' for v in self.events))

    def expected(self,passed=True):
        values={
            'tests.json':(json.dumps({'Passing':'CaseFile'},sort_keys=True,indent=2)+'\n').encode(),
            'cases.jsonl':(''.join(json.dumps(v,sort_keys=True)+'\n' for v in self.events if v['case']=='DispatchTests/Passing/testExample')).encode(),
            'CaseFile/testExample/JOURNAL.rpl.zst':APP,
            'CaseFile/testExample/link-1-0.rpl.zst':NATIVE,
            'CaseFile/testExample/link-2-0.rpl.zst':b'',
            'CaseFile/testExample/remote/collection.json':b'{"files":{},"platform":"linux"}\n',
        } if passed else {'tests.json':b'{}\n','cases.jsonl':b''}
        manifest={'passed':['DispatchTests/Passing/testExample'] if passed else [],
                  'files':{name:hashlib.sha256(value).hexdigest() for name,value in values.items()},
                  'source':{name:hashlib.sha256((self.run/name).read_bytes()).hexdigest() for name in ['tests.json','cases.jsonl']}}
        values['manifest.json']=(json.dumps(manifest,sort_keys=True,indent=2)+'\n').encode()
        values['SHA256SUMS']=''.join(hashlib.sha256(value).hexdigest()+'  '+name+'\n' for name,value in sorted(values.items())).encode()
        return values

    def test_a_journal_that_is_its_case_folder_needs_an_app_link_there(self):
        # The app journal's rows are in the case's app links: the case's folder is its journal.
        for event in self.events:
            if event.get('outcome'):event['journal']=event['journal'].rsplit('/',1)[0]
        self.write()
        self.assertEqual(store.select(self.run,self.dest,False)['passed'],['DispatchTests/Passing/testExample'])
        for name in ['link-1-0.rpl.zst','link-2-0.rpl.zst']:(self.run/'CaseFile/testExample'/name).unlink()
        with self.assertRaisesRegex(ValueError,'^missing journal for DispatchTests/Passing/testExample$'):store.select(self.run,self.dest,False)

    def test_selection_preserves_complete_tree_names_bytes_and_failed_evidence(self):
        before=tree(self.run);plan=store.select(self.run,self.dest,False)
        expected={'passed':['DispatchTests/Passing/testExample'],
                  'excluded':[{'case':'DispatchTests/'+c+'/testExample','reason':reason} for c,reason in [('Failing','not passed'),('Skipped','not passed'),('Unfinished','unfinished')]],
                  'files':{n:hashlib.sha256(b).hexdigest() for n,b in self.expected().items()},'applied':False,'existing':False}
        self.assertEqual(plan,expected);self.assertFalse(self.dest.exists());self.assertEqual(tree(self.run),before)
        self.assertEqual(store.select(self.run,self.dest,True),dict(expected,applied=True))
        self.assertEqual(tree(self.dest),self.expected());self.assertEqual(tree(self.run),before)
        self.assertEqual(store.select(self.run,self.dest,True),dict(expected,applied=True,existing=True))

    def test_conflicts_and_unsafe_or_incomplete_passes_do_not_publish(self):
        store.select(self.run,self.dest,True);before=tree(self.dest)
        (self.run/'CaseFile/testExample/link-1-0.rpl.zst').write_bytes(b'changed')
        with self.assertRaises(ValueError):store.select(self.run,self.dest,True)
        self.assertEqual(tree(self.dest),before)
        for name in ['../escape','nested/file','..','']:
            self.mapping['Passing']=name;(self.run/'tests.json').write_text(json.dumps(self.mapping))
            with self.assertRaises(ValueError):store.select(self.run,self.root/'never',True)
            self.assertFalse((self.root/'never').exists())
        self.mapping['Passing']='CaseFile';(self.run/'tests.json').write_text(json.dumps(self.mapping))
        link=self.run/'CaseFile/testExample/escape.rpl.zst';link.symlink_to(self.run/'tests.json')
        with self.assertRaises(ValueError):store.select(self.run,self.root/'never',True)
        link.unlink();self.events[1]['journal']='/virtual/CaseFile/testExample/missing.rpl.zst';self.write()
        with self.assertRaises(ValueError):store.select(self.run,self.root/'never',True)
        self.assertFalse((self.root/'never').exists())

    def test_selected_directory_ancestors_cannot_redirect_outside_the_run(self):
        folder=self.run/'CaseFile';outside=self.root/'outside';folder.rename(outside);folder.symlink_to(outside,target_is_directory=True)
        with self.assertRaises(ValueError):store.select(self.run,self.dest,True)
        self.assertFalse(self.dest.exists())

    def test_unfinished_retry_and_disagreeing_outcomes_are_not_passes(self):
        self.events.append({'case':'DispatchTests/Passing/testExample','event':'start','time':3});self.write()
        plan=store.select(self.run,self.dest,False)
        self.assertEqual((plan['passed'],plan['files']),([],{n:hashlib.sha256(b).hexdigest() for n,b in self.expected(False).items()}))
        self.events.append({'case':'DispatchTests/Passing/testExample','event':'end','outcome':'failed','journal':'/virtual/CaseFile/testExample/JOURNAL.rpl.zst'});self.write()
        self.assertEqual(store.select(self.run,self.dest,False)['passed'],[])

    @unittest.skipUnless(shutil.which('sha256sum'),'Independent GNU checksum verifier')
    def test_checksums_verify_the_payload_and_manifest_with_escaped_names(self):
        name='line\nslash\\return\r.rpl.zst'
        (self.run/'CaseFile/testExample'/name).write_bytes(NATIVE)
        store.select(self.run,self.dest,True)
        verified=subprocess.run(['sha256sum','--check','--status','SHA256SUMS'],cwd=self.dest,capture_output=True)
        self.assertEqual((verified.returncode,verified.stdout,verified.stderr),(0,b'',b''))
        manifest=json.loads((self.dest/'manifest.json').read_text())
        self.assertEqual(manifest['files'],{n:hashlib.sha256(value).hexdigest() for n,value in tree(self.dest).items() if n not in ['manifest.json','SHA256SUMS']})
        self.assertNotIn(str(self.run),(self.dest/'manifest.json').read_text())
        (self.dest/'manifest.json').write_bytes(b'changed')
        rejected=subprocess.run(['sha256sum','--check','--status','SHA256SUMS'],cwd=self.dest,capture_output=True)
        self.assertNotEqual(rejected.returncode,0)

    def test_store_metadata_tampering_is_a_conflict_and_is_never_replaced(self):
        store.select(self.run,self.dest,True)
        original=tree(self.dest)
        for name in ['manifest.json','SHA256SUMS']:
            (self.dest/name).write_bytes(b'changed')
            with self.assertRaises(ValueError):store.select(self.run,self.dest,True)
            self.assertEqual(tree(self.dest),dict(original,**{name:b'changed'}))
            (self.dest/name).write_bytes(original[name])

if __name__=='__main__':unittest.main()
