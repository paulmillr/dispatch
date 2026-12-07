"""Frozen clock/comparison contracts; fixtures are recorded-format metadata, never live timings."""
import importlib.util,unittest
from pathlib import Path
import sys
sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
spec=importlib.util.spec_from_file_location('latency',Path(__file__).with_name('latency.py'));module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module)

class Latency(unittest.TestCase):
 def test_old_journals_keep_record_indices_and_millisecond_clock(self):
  rows=module.old(iter(['App wire old\n','12 78.890 app/10 out.wire request 1 echo {}\n','17 123.633 app/10 in.read -> response 1 {result: null}\n','17 123.633 app/10 in.read -> notify 1 tick {}\n','complete\n']))
  self.assertEqual(rows,dict(first=78890000,last=123633000,records=18,steps=[],calls=[dict(metric='call',record=12,result=17,clock=78890000,ns=44743000,stream='app/10',direction='in',route=0,call=1,command='echo',status='ok',quantum=1000)],complete=True))
 def test_old_core_uses_only_its_stdio_descriptors(self):
  rows=module.old(iter(['Native wire old\n','2 0.001 startup stdio -> {read: 18, write: 19}\n','5 0.010 startup read {fd: 7, length: 32} -> request 1 unrelated {}\n','6 0.020 startup read {fd: 18, length: 32} -> request 1 echo {}\n','7 0.030 startup write {fd: 19, length: 32} -> response 1 {error: {message: "no"}}\n','complete\n']))
  self.assertEqual(rows['calls'],[dict(metric='call',record=6,result=7,clock=20000,ns=10000,stream='stdio',direction='in',route=0,call=1,command='echo',status='error',quantum=1000)])
 def test_incomplete_captures_are_refused(self):
  with self.assertRaises(ValueError):module.old(iter(['App wire old\n','1 0.001 app/1 out.wire request 1 echo {}\n']))
 def test_ten_percent_medians_counts_records_and_unmatched(self):
  def row(test,kind,ns,record):return dict(test=test,command=kind,ns=ns,record=record,result=record+1,status='ok',direction='in',metric='call',path='a',quantum=0)
  new=[row('T','new',v,n) for n,v in enumerate([109,121,111])]+[row('U','unmatched',100,20)]
  old=[row('T','old',100,30),row('T','old',100,40)]
  report=module.compare(new,old,[],{'new':['old']})
  self.assertEqual(report['calls'],[dict(test='T',command='new',old_commands=['old'],status='ok',old_ns=100,new_ns=111,delta_ns=11,old_n=2,new_n=3,quantum=0,slower=True,records=new[:3],old_records=old)])
  self.assertEqual(report['unmatched'],[dict(test='U',command='unmatched',status='ok',new_n=1)])
  self.assertEqual(module.compare([row('T','new',110,1)],old,[],{'new':['old']})['calls'][0]['slower'],False)
 def test_quantization_does_not_create_a_regression(self):
  def row(ns):return dict(test='T',command='same',ns=ns,record=1,result=2,status='ok',direction='in',metric='call',path='a',quantum=1000)
  self.assertEqual(module.compare([row(1101)],[row(1000)],[],{})['calls'][0]['slower'],False)

 def test_helper_and_app_boundaries_are_never_pooled(self):
  def row(ns,boundary):return dict(test='T',command='same',ns=ns,record=1,result=2,status='ok',direction='in',metric='call',path='a',quantum=0,boundary=boundary)
  new=[row(200,'link')];helper=row(100,'helper');app=row(10000,'app')
  self.assertEqual(module.compare(new,[helper,app],[],{})['calls'][0]['old_records'],[helper])
  self.assertEqual(module.compare(new,[app],[],{})['calls'][0]['old_records'],[app])

 def test_empty_alias_marks_changed_work_as_incomparable(self):
  row=dict(test='T',command='same',ns=100,record=1,result=2,status='ok',direction='in',metric='call',path='a',quantum=0)
  report=module.compare([row],[row],[],{'same':[]})
  self.assertEqual((report['calls'],report['unmatched']),([],[dict(test='T',command='same',status='ok',new_n=1)]))

 def test_both_recorded_clocks_contribute_uncertainty(self):
  def row(ns,quantum):return dict(test='T',command='same',ns=ns,record=1,result=2,status='ok',direction='in',metric='call',path='a',quantum=quantum)
  self.assertFalse(module.compare([row(111,10)],[row(100,0)],[],{})['calls'][0]['slower'])
  spans=[dict(test='T',corpus='old',ns=10000),dict(test='T',corpus='new',ns=12200)]
  self.assertFalse(module.compare([],[],spans,{})['tests'][0]['slower'])

 def test_partial_frame_diagnostics_are_not_calls_or_results(self):
  rows=module.old(iter(['Native wire old\n','1 0.001 startup stdio -> {read: 18, write: 19}\n',
   '2 0.002 startup read {fd: 18, length: 65536} -> request 7 continues (65523 of 91190 bytes)\n',
   '3 0.003 startup read {fd: 18, length: 65536} -> request 7 echo {}\n',
   '4 0.004 startup write {fd: 19, length: 65536} -> response 7 continues (65523 of 91190 bytes)\n',
   '5 0.005 startup write {fd: 19, length: 65536} -> response 7 {result: null}\n','complete\n']))
  self.assertEqual(rows['calls'],[dict(metric='call',record=3,result=5,clock=3000,ns=2000,stream='stdio',direction='in',route=0,call=7,command='echo',status='ok',quantum=1000)])

if __name__=='__main__':unittest.main()
