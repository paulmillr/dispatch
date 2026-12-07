#!/usr/bin/env python3
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import sys
sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
spec=importlib.util.spec_from_file_location('cases',Path(__file__).with_name('cases.py'))
cases=importlib.util.module_from_spec(spec)
spec.loader.exec_module(cases)

class Cases(unittest.TestCase):
    def test_a_journal_that_is_its_case_folder_is_the_rows_of_its_app_links(self):
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as name:
            root=Path(name)
            (root/'tests.json').write_text(json.dumps({'A':'Shared'}))
            # Its folder named, or a journal file the run never wrote (the journal's rows went to its helpers).
            rows=[{'case':'DispatchTests/A/one','event':'start'},{'case':'DispatchTests/A/one','event':'end','outcome':'passed','journal':'/staging/Shared/one'},
                  {'case':'DispatchTests/A/two','event':'start'},{'case':'DispatchTests/A/two','event':'end','outcome':'passed','journal':'/staging/Shared/two/1B4E.rpl.zst'}]
            (root/'cases.jsonl').write_text(''.join(json.dumps(row)+'\n' for row in rows))
            self.assertEqual(cases.load(root),[{'case':'DispatchTests/A/one','folder':str(root/'Shared/one'),'journal':'rows','outcome':'passed','events':rows[:2]},
                                               {'case':'DispatchTests/A/two','folder':str(root/'Shared/two'),'journal':'rows','outcome':'passed','events':rows[2:]}])

    def test_outcomes_and_transport_proof_are_independent(self):
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as name:
            root=Path(name)
            (root/'tests.json').write_text(json.dumps({'A':'Shared','B':'Other'}))
            rows=[{'case':'DispatchTests/A/one','event':'start'},
                  {'case':'DispatchTests/A/one','event':'end','outcome':'passed','journal':'/source/journal.rpl.zst'},
                  {'case':'DispatchTests/A/two','event':'start'},
                  {'case':'DispatchTests/A/two','event':'end','outcome':'failed','journal':'/source/two.rpl.zst'},
                  {'case':'DispatchTests/B/three','event':'start'}]
            (root/'cases.jsonl').write_text(''.join(json.dumps(row)+'\n' for row in rows))
            for folder,journal in [('Shared/one','journal.rpl.zst'),('Shared/two','two.rpl.zst')]:
                (root/folder).mkdir(parents=True);(root/folder/journal).write_bytes(b'')
            actual=cases.load(root)
            self.assertEqual(actual,[{'case':'DispatchTests/A/one','folder':str(root/'Shared/one'),'journal':'journal.rpl.zst','outcome':'passed','events':rows[:2]},
                                     {'case':'DispatchTests/A/two','folder':str(root/'Shared/two'),'journal':'two.rpl.zst','outcome':'failed','events':rows[2:4]},
                                     {'case':'DispatchTests/B/three','folder':str(root/'Other/three'),'journal':None,'outcome':'unfinished','events':rows[4:]}])
            self.assertEqual(cases.proof('DispatchTests/A/one udp\npipe DispatchTests/A/two\n'),{'DispatchTests/A/one':'udp','DispatchTests/A/two':'pipe'})
            self.assertEqual(cases.proof('A.one udp\nB.three none\n'),{'DispatchTests/A/one':'udp','DispatchTests/B/three':'none'})
            with self.assertRaisesRegex(ValueError,'conflicting'):
                cases.proof('DispatchTests/A/one udp\nDispatchTests/A/one pipe\n')
            with self.assertRaisesRegex(ValueError,'conflicting'):
                cases.proof('A.one udp\nDispatchTests/A/one pipe\n')
            # The run's transport report (mac/transport.py): its kinds, its outcome and pid columns; untold/refused prove nothing.
            report='A.one udp-up passed 7,8\nA.two udp-norx failed 9\nB.three fallback passed 4 "no route"\nB.four untold failed 5\nB.five refused failed 6\nB.six none passed \n'
            self.assertEqual(cases.proof(report),{'DispatchTests/A/one':'udp','DispatchTests/A/two':'udp','DispatchTests/B/three':'pipe','DispatchTests/B/six':'none'})

    def test_a_capture_finds_its_companions_where_the_collector_put_them(self):
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as name:
            root=Path(name)
            local,host=root/'case',root/'case/192.0.2.1'
            for path in [local/'reactor-7-0.rpl.zst',local/'helper-7-1.rpl.zst',host/'a1/reactor-9-0.rpl.zst',host/'b2/helper-9-3.rpl.zst',host/'c3/files-9-0.rpl.zst']:
                path.parent.mkdir(parents=True,exist_ok=True);path.write_bytes(b'')
            (host/'collection.json').write_text('{}')
            names=lambda paths:sorted(p.relative_to(root).as_posix() for p in paths if p.is_file())
            self.assertEqual((names(cases.companions(local/'reactor-7-0.rpl.zst')),names(cases.companions(host/'a1/reactor-9-0.rpl.zst'))),
                             (['case/helper-7-1.rpl.zst','case/reactor-7-0.rpl.zst'],
                              ['case/192.0.2.1/a1/reactor-9-0.rpl.zst','case/192.0.2.1/b2/helper-9-3.rpl.zst','case/192.0.2.1/c3/files-9-0.rpl.zst']))

    def test_admission_requires_actual_recorded_boundaries(self):
        complete={'complete':True,'layer':'native','wire':0,'records':8,'streams':{}}
        files={'journal.rpl.zst':dict(complete,layer='app'),'link-7-0.rpl.zst':dict(complete,streams={'link':0})}
        self.assertEqual(cases.admit(files,'pipe'),('pipe',['missing reactor pass observations']))
        self.assertEqual(cases.admit(files,'udp'),('udp',['missing raw UDP stream','missing reactor pass observations']))
        files['reactor-7-0.rpl.zst']=dict(complete,streams={'reactor':1,'app':0})
        self.assertEqual(cases.admit(files,'none'),('local',[]))
        files['link-7-0.rpl.zst']=dict(complete,complete=False,error='capture cut after record 8')
        self.assertEqual(cases.admit(files,'udp'),('udp',['link-7-0.rpl.zst: capture cut after record 8','missing raw UDP stream']))
        files['link-7-0.rpl.zst']=dict(complete,streams={'link':0})
        files['datagrams.rpl.zst']=dict(complete,records=100,streams={'socket':2,'unrelated':1},operations={'socket':{'open':1,'close':1},'unrelated':{'read':96,'write':2}})
        self.assertEqual(cases.admit(files,'udp'),('udp',['missing raw UDP stream']))
        files['datagrams.rpl.zst']['operations']['socket']={'open':1,'read':1,'write':1,'close':1}
        self.assertEqual(cases.admit(files,'udp'),('udp',[]))

    def test_summary_retains_every_result_and_never_turns_missing_data_into_a_pass(self):
        rows=[{'status':'passed','transport':'udp'},{'status':'diverged','transport':'udp','record':17},
              {'status':'not replayable','transport':'local','reason':'missing System companion'},
              {'status':'not replayable','transport':'pipe','reason':'missing System companion'}]
        self.assertEqual(cases.total(rows),{'passed':1,'diverged':1,'not replayable':2,'sum':4,'udp':2,'local':1,'pipe':1})

    def test_matched_helper_frames_do_not_certify_unexecuted_udp(self):
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as name:
            root=Path(name)
            payload=bytes(range(256))*4  # summaries/replay are mocked; bytes only exercise file intake
            observations={'app.rpl.zst':{'complete':True,'layer':'app','streams':{}},
                'reactor-7-0.rpl.zst':{'complete':True,'layer':'native','streams':{'reactor':1,'udp':0}},
                'udp-7-0.rpl.zst':{'complete':True,'layer':'native','streams':{'udp':2},'operations':{'udp':{'read':1,'write':1}}}}
            for file in observations:(root/file).write_bytes(payload)
            case={'case':'DispatchTests/A/one','folder':str(root),'journal':'app.rpl.zst'}
            matched={'status':'passed','passes':3,'udp_replayed':False}
            with patch.object(cases,'summary',side_effect=lambda _,p:observations[p.name]),patch.object(cases,'replay',return_value=matched):
                result=cases.gate(case,'udp',None,None,root)
            self.assertEqual(result,{'case':'DispatchTests/A/one','transport':'udp','status':'not replayable',
                'reason':'helper frames matched; raw UDP transport was not executed','helpers':[matched]})

    def test_udp_ran_only_when_a_reactor_replayed_it_and_none_carried_unrecorded_udp(self):
        # udp_replayed per reactor: true (its UDP link ran on its datagrams), null (no UDP of its own), false (not recorded).
        outcomes=[[True,None],[None,None],[True,False],[False],[]]
        self.assertEqual([cases.udp([{'udp_replayed':value} for value in row]) for row in outcomes],[True,False,False,False,False])

if __name__=='__main__':unittest.main()
