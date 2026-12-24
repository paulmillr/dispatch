#!/usr/bin/env python3
import importlib.util
import os
import json
from unittest.mock import patch
from pathlib import Path
import tempfile
import unittest

import sys
sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
spec=importlib.util.spec_from_file_location('regress',Path(__file__).with_name('regress.py'))
regress=importlib.util.module_from_spec(spec)
spec.loader.exec_module(regress)

class Regression(unittest.TestCase):
    def test_boundary_differences_and_io_failures_remain_distinct(self):
        rows=[{'status':'passed','udp_replayed':True},
              {'status':'diverged','reason':'capture record 96: whole app envelope differs','runtime':'reactor-7-0.rpl.zst'},
              {'status':'diverged','reason':'capture record 1613: expected native foreground, got process','record':1613},
              {'status':'not replayable','reason':'missing System companion'}]
        self.assertEqual([regress.classify(row) for row in rows],[
            {'status':'same'},
            {'status':'changed','record':96,'runtime':'reactor-7-0.rpl.zst','reason':'capture record 96: whole app envelope differs'},
            {'status':'broke','record':1613,'reason':'capture record 1613: expected native foreground, got process'},
            {'status':'unreplayable','reason':'missing System companion'}])
        self.assertEqual(regress.classify({'status':'diverged','reason':'worker killed by signal 9'}),{'status':'broke','reason':'worker killed by signal 9'})
        # The oracle names both envelopes (udp-12, build-50 corpus on a later tree).
        reason='capture record 67: whole app envelope differs (recorded notify pty.state, live notify pty.state)'
        self.assertEqual(regress.classify({'status':'diverged','reason':reason}),{'status':'changed','record':67,'reason':reason})

    def test_the_targeted_run_is_every_case_not_same_any_more(self):
        rows=[{'case':'DispatchTests/A/one','status':'changed'},{'case':'DispatchTests/A/two','status':'same'},
              {'case':'DispatchTests/B/three','status':'diverged-io'},{'case':'DispatchTests/A/one','status':'broke'},
              {'case':'DispatchTests/C/four','status':'unreplayable'},{'case':'DispatchTests/C/five','status':'app-only'},
              {'case':'DispatchTests/A/zero','status':'broke'}]
        self.assertEqual(regress.targets(rows),['DispatchTests/A/one','DispatchTests/A/zero','DispatchTests/B/three'])

    def test_a_build_holds_the_first_free_slot(self):
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as name:
            slots=[Path(name)/'cargo.lock',Path(name)/'cargo.lock.1']
            first=regress.hold(slots);second=regress.hold(slots)
            self.assertEqual([first.name,second.name],[str(slots[0]),str(slots[1])])
            first.close();second.close()
            self.assertIsNone(regress.hold([]))

    def test_a_different_io_request_is_not_a_crash(self):
        # The replayed helper asked the world something the capture does not have next (an added, missing or changed
        # System/file request, another descriptor layout): its I/O changed, which only a re-record can tell apart from a
        # behaviour change. Messages as the System, files tape and case replay word them (udp-10 build-48 results).
        for reason in ['capture record 18: invalid file capture: record 18 on plugin/0: expected submit, got submit; arguments match: false',
                       'unconsumed: harness/0 executable record=2 remaining=4','unconsumed stream: mux/1 read fd=7 bytes=12',
                       'capture record 40: file I/O record 3: operation arguments differ','capture record 9: reactor descriptor layout differs']:
            self.assertEqual(regress.classify({'status':'diverged','reason':reason}),{'status':'diverged-io','reason':reason})

    def test_counts_keep_unreplayable_and_changed_as_regressions(self):
        rows=[{'status':x} for x in ['same','changed','broke','unreplayable','unreplayable']]
        rows+=[{'status':'app-only'},{'status':'diverged-io'}]
        self.assertEqual(regress.count(rows),{'same':1,'changed':1,'diverged-io':1,'broke':1,'unreplayable':2,'app-only':1,'sum':7,'regressions':3,'app-recorded':0})

    def test_reasons_group_by_cause(self):
        rows=[{'status':'unreplayable','reason':'missing or ambiguous System companion for reactor-12-0.rpl.zst'},
              {'status':'unreplayable','reason':'missing or ambiguous System companion for reactor-7-1.rpl.zst'},
              {'status':'unreplayable','reason':'127.0.0.1/6b8cf6d03f9b/udp-58412.rpl.zst: zstd stream exceeds its expansion limit'},
              {'status':'unreplayable','reason':'127.0.0.1/8fbf132f2fd9/reactor-58.rpl.zst: zstd stream exceeds its expansion limit'},
              {'status':'unreplayable','reason':'capture record 15: SSH/bootstrap I/O is not captured for this reactor'},{'status':'same'}]
        self.assertEqual(regress.reasons(rows),{('unreplayable','missing or ambiguous System companion for reactor-N-N.rpl.zst'):2,
            ('unreplayable','…/udp-N.rpl.zst: zstd stream exceeds its expansion limit'):1,('unreplayable','…/reactor-N.rpl.zst: zstd stream exceeds its expansion limit'):1,
            ('unreplayable','capture record N: SSH/bootstrap I/O is not captured for this reactor'):1,('same','all recorded boundaries matched'):1})

    def test_an_earlier_result_selects_its_same_cases(self):
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as name:
            prior=Path(name)
            (prior/'summary.json').write_text(json.dumps({'runs':{'half1':'/results/half1'},'proofs':{'half1':'/reports/t.txt'},'baseline':'build-49','suite':1652}))
            rows=[{'run':'half1','case':'DispatchTests/A/one','status':'same'},{'run':'half1','case':'DispatchTests/A/two','status':'app-only'},
                  {'run':'half1','case':'DispatchTests/B/three','status':'unreplayable'},{'run':'half1','case':'DispatchTests/B/four','status':'same'}]
            (prior/'results.jsonl').write_text(''.join(json.dumps(row)+'\n' for row in rows))
            self.assertEqual(regress.against(prior),({'half1':'/results/half1'},{'half1':'/reports/t.txt'},'build-49',1652,
                {('half1','DispatchTests/A/one'),('half1','DispatchTests/B/four')}))

    def test_build_headroom_leaves_page_cache_out(self):
        # memory.stat of this host's run during a gate (bytes): page cache is reclaimable, a build never waits on it.
        stat='anon 4421890048\nfile 1674256384\nkernel 252231680\ninactive_file 620257280\n'
        self.assertEqual(regress.headroom(stat,'6871945216\n','8589934592\n'),6871945216-4421890048-252231680)
        self.assertEqual(regress.headroom(stat,'max\n','8589934592\n'),8589934592-4421890048-252231680)
        self.assertIsNone(regress.headroom(stat,'max\n','max\n'))

    def test_a_case_without_any_helper_is_app_only(self):
        # Only its app journal, which never started a helper: nothing to replay on the helper side. A journal that started
        # one without a helper capture beside it, or a helper capture of its own, is not app-only.
        app={'complete':True,'layer':'app','streams':{},'operations':{'app/0':{'seed':1,'made':1,'finish':1},'app/1':{'open.step':1,'in.result':1}}}
        started=dict(app,operations=dict(app['operations'],**{'app/2':{'open.observe.protocol helper':1,'in.result':1}}))
        remote={'complete':True,'layer':'native','streams':{'reactor':1,'udp':0}}
        payload=bytes(range(256))*4  # summaries/replay are mocked; bytes only exercise file intake
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as name:
            root=Path(name)
            for index,observed in enumerate([{'j.rpl.zst':app},{'j.rpl.zst':started},{'j.rpl.zst':app,'h/reactor-9-0.rpl.zst':remote},{'j.rpl.zst':dict(app,complete=False)}]):
                folder=root/str(index);(folder/'h').mkdir(parents=True)
                for file in observed:(folder/file).write_bytes(payload)
                work=root/('w'+str(index));work.mkdir()
                with patch.object(regress.cases,'summary',side_effect=lambda _,p,o=observed,f=folder:o[p.relative_to(f).as_posix()]):
                    result=regress.check({'case':'DispatchTests/A/one','folder':str(folder),'journal':'j.rpl.zst'},'none',None,None,work,[])
                self.assertEqual(result['status'],'app-only' if index==0 else 'unreplayable',index)

    def test_landing_attribution_is_evidence_not_timestamp(self):
        row={'case':'DispatchTests/A/one','status':'changed','boundary':'app','code':['parts/chat.rs']}
        ledger=[{'id':'chat-1','owner':'chat','files':['parts/chat.rs'],'boundaries':['app']},
                {'id':'pty-1','owner':'pty','files':['parts/pty.rs'],'boundaries':['app']}]
        self.assertEqual(regress.attribute(row,ledger),{'landings':['chat-1'],'owners':['chat'],'accepted':False})
        self.assertEqual(regress.attribute(dict(row,code=[]),ledger),{'landings':[],'owners':[],'accepted':False})
        ledger[0]['intended_cases']=[row['case']]
        self.assertEqual(regress.attribute(row,ledger),{'landings':['chat-1'],'owners':['chat'],'accepted':True})

    def test_source_fingerprint_includes_link_target_contents(self):
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as name:
            root=Path(name);(root/'helper').mkdir();(root/'helper/Cargo.toml').write_text('[package]')
            real=root/'actual.rs';real.write_text('original')
            (root/'link.rs').symlink_to(real)
            before=regress.source(root)
            real.write_text('changed')
            after=regress.source(root)
            self.assertNotEqual(before,after)
            self.assertEqual(after[1]['link.rs'],{'sha256':regress.digest(real),'symlink':str(real)})

    def test_intake_keeps_nested_journal_and_missing_case(self):
        payload=bytes(range(256))*4  # summaries/replay are mocked; bytes only exercise file intake
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as name:
            root=Path(name);folder=root/'local';folder.mkdir()
            (folder/'journal.rpl.zst').write_bytes(payload)
            case={'case':'DispatchTests/A/one','folder':str(root),'journal':'journal.rpl.zst'}
            work=root/'evidence';work.mkdir()
            observed={'complete':True,'layer':'app','streams':{},'records':8}
            with patch.object(regress.cases,'summary',return_value=observed):
                result=regress.check(case,'udp',None,None,work,[])
            self.assertEqual({key:result[key] for key in ('case','status','transport','reason')},
                {'case':case['case'],'status':'unreplayable','transport':'udp','reason':'missing raw UDP stream; missing reactor pass observations'})
            details=json.loads((work/'captures.json').read_text())
            self.assertEqual(details['sha256'],{'local/journal.rpl.zst':regress.digest(folder/'journal.rpl.zst')})
            work2=root/'evidence2';work2.mkdir()
            result=regress.check(dict(case,folder=str(root/'absent')),'udp',None,None,work2,[])
            self.assertEqual(result['status'],'unreplayable')
            self.assertEqual(result['case'],case['case'])

    def test_worker_receipt_rejects_stale_tree_or_binary(self):
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as name:
            path=Path(name)/'worker';path.write_bytes(b'opaque executable fingerprint')
            receipt={'tree':'tree-a','worker':regress.digest(path)}
            self.assertEqual(regress.bind(receipt,'tree-a',path),[])
            self.assertEqual(regress.bind(receipt,'tree-b',path),['worker was built against a different helper tree'])
            path.write_bytes(b'changed executable fingerprint')
            self.assertEqual(regress.bind(receipt,'tree-a',path),['worker executable differs from its build receipt'])

if __name__=='__main__':unittest.main()
