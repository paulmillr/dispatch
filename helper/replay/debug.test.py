#!/usr/bin/env python3
import importlib.util
from pathlib import Path
import unittest

import sys
sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
spec=importlib.util.spec_from_file_location('debug',Path(__file__).with_name('debug.py'))
debug=importlib.util.module_from_spec(spec)
spec.loader.exec_module(debug)

class Debug(unittest.TestCase):
    def test_first_assertion_requires_a_recorded_or_provided_anchor(self):
        case={'journal':'app.rpl.zst','events':[{'event':'end','outcome':'failed'}]}
        with self.assertRaisesRegex(ValueError,'first assertion was not recorded'):debug.locate(case,None)
        self.assertEqual(debug.locate(case,'link.rpl.zst@17'),{'file':'link.rpl.zst','record':17,'source':'provided'})
        case['events']=[{'event':'failure','record':11},{'event':'failure','record':18}]
        self.assertEqual(debug.locate(case,None),{'file':'app.rpl.zst','record':11,'source':'assertion'})
        for path in ['../outside@1','/outside@1','link.rpl.zst@-1']:
            with self.subTest(path=path),self.assertRaises(ValueError):debug.locate(case,path)

    def test_clocks_only_merge_when_their_relation_is_known(self):
        anchor={'file':'app','record':3,'clock':100,'source':'provided'}
        groups=[('app',{'rows':[{'record':2,'clock':95},{'record':3,'clock':100}],'complete':True}),
                ('link',{'rows':[{'record':7,'clock':14}],'complete':False,'error':'cut after record 7'}),
                ('io',{'rows':[{'record':8,'clock':1}],'complete':True})]
        result=debug.combine(groups,anchor,{'link':{'offset_ns':90,'basis':'supplied calibration'}},20)
        self.assertEqual(result,{'anchor':anchor,'timeline':[
            {'file':'app','record':2,'clock':95,'relative_ns':-5,'alignment':'anchor'},
            {'file':'app','record':3,'clock':100,'relative_ns':0,'alignment':'anchor'},
            {'file':'link','record':7,'clock':14,'relative_ns':4,'alignment':'provided','basis':'supplied calibration'}],
            'unaligned':[{'file':'io','rows':[{'record':8,'clock':1}],'placement':'tail; clock relation to assertion is unknown'}],
            'captures':[{'file':'app','complete':True},{'file':'link','complete':False,'error':'cut after record 7'},{'file':'io','complete':True}],
            'omitted':0})
        result=debug.combine(groups,anchor,{},1)
        self.assertEqual(result['timeline'],[{'file':'app','record':3,'clock':100,'relative_ns':0,'alignment':'anchor'}])
        self.assertEqual(result['omitted'],1)

if __name__=='__main__':unittest.main()
