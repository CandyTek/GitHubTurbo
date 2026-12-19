"""Checks for failure accounting and report integrity; no external network."""
import json
import pathlib
import tempfile
import threading
import unittest
from unittest import mock
import urllib.error
import urllib.request
import bench

class Tests(unittest.TestCase):
    def test_fixed_routes_reject_private_and_unrelated_hosts(self):
        for value in [{'github.com':['127.0.0.1']},{'evil.test':['1.1.1.1']},{'github.com':[]}]:
            with self.assertRaises(ValueError):bench.options({'fixed_ips':value})
        mapping={'github.com':['140.82.116.4']}
        self.assertEqual(bench.options({'fixed_ips':mapping})['fixed_ips'],mapping)
        self.assertNotIn('fixed_ips',bench.options({'fixed_ips':None}))
    def test_server_reserves_a_single_loopback_listener(self):
        server=bench.LoopbackServer(('127.0.0.1',0),bench.Handler)
        try:
            with self.assertRaises(OSError):
                bench.LoopbackServer(('127.0.0.1',server.server_port),bench.Handler)
        finally:server.server_close()
    def test_experiments_change_one_flag_on_the_same_binary(self):
        value=bench.options({'feature':'range_memo','candidate':'build.exe'})
        self.assertEqual(value['baseline'],'build.exe')
        self.assertEqual(value['baseline_options'],{'segmented_downloads':True,'range_memo':False})
        self.assertEqual(value['candidate_options'],{'segmented_downloads':True,'range_memo':True})
        for feature in ['probe_reuse','range_memo','range_pipeline','adaptive_split','segmented_downloads']:
            value=bench.options({'feature':feature,'candidate':'build.exe'})
            a,b=value['baseline_options'],value['candidate_options']
            self.assertEqual([key for key in a if a[key]!=b[key]],[feature])

    def test_run_lock_prevents_competing_cli_bandwidth(self):
        with tempfile.TemporaryDirectory() as folder:
            path=pathlib.Path(folder)/'lock'
            first=bench.RunLease(path)
            try:
                with self.assertRaises(RuntimeError):bench.RunLease(path)
            finally:first.close()
            again=bench.RunLease(path);again.close()

    def test_focus_presets_are_one_cold_pair_without_unrelated_requests(self):
        for feature,cases in bench.FOCUS.items():
            config=bench.options({'feature':feature,'candidate':'new.exe'})
            self.assertEqual((config['cases'],config['rounds'],config['phases']),(cases,1,'cold'))
            self.assertEqual(config['timeout'],30 if feature=='repo_boost' else 120)
            self.assertNotIn('api',cases)
            self.assertEqual(config['baseline'],config['candidate'])
            a,b=config['baseline_options'],config['candidate_options']
            self.assertEqual([k for k in a if a[k]!=b[k]],[feature])
            for key in ['prewarm','host_sources','release_api_fallback']:
                self.assertFalse(b[key])
            if feature=='download_boost':
                self.assertTrue(b['flow_rescue'])
                self.assertFalse(b['segmented_downloads'])
        custom=bench.options(dict(feature='repo_boost',cases=['repo-files'],rounds=2))
        self.assertEqual((custom['cases'],custom['rounds']),(['repo-files'],2))

    def test_stop_on_rate_limit_only(self):
        for result in [{'code':429},{'code':'403','headers':{'retry-after':'45'}},
                       {'code':200,'final_host':'api.github.com','headers':{'x-ratelimit-remaining':'0'}},
                       {'code':403,'headers':{'x-ratelimit-remaining':'0'}},
                       {'code':200,'app_after':{'health':{'edges':[{'throttled':True}]}}},
                       {'error':'The requested URL returned error: 429'}]:
            self.assertTrue(bench.rate_limited(result))
        for result in [{'code':403},{'code':200,'headers':{'x-ratelimit-remaining':'0'}},{}]:
            self.assertFalse(bench.rate_limited(result))

    def test_throttled_backup_in_warmup_stops_before_timed_request(self):
        with tempfile.TemporaryDirectory() as folder:
            work=pathlib.Path(folder)
            with mock.patch.multiple(bench,WORK=work,RUNS=work), \
                    mock.patch.object(bench,'Sidecar') as sidecar, \
                    mock.patch.object(bench,'command',return_value={'stdout':'local'}), \
                    mock.patch.object(bench,'Monitor') as monitor:
                monitor.return_value.peaks={}
                app=sidecar.return_value
                app.initial={'version':'local'}
                app.status.side_effect=[{}, {'health':{'edges':[{'throttled':True}]}}]
                config=bench.options(dict(feature='repo_boost',candidate=__file__,routes=['candidate'],phases='warm'))
                runner=bench.Runner(config)
                runner.http=mock.Mock(return_value=dict(success=True,code=200,seconds=0.2,bytes=42,bps=210))
                runner.run()
                runner.http.assert_called_once()
                self.assertEqual(runner.report['state'],'failed')
                self.assertIn('限流',runner.report['error'])
                self.assertTrue(runner.report['rows'][0]['is_primer'])
                self.assertEqual(runner.report['summary'][0]['successes'],0)

    def test_placeholder_html_or_error_json_is_never_a_success(self):
        with tempfile.TemporaryDirectory() as folder:
            file=pathlib.Path(folder)/'body'
            def errors(kind,body):
                file.write_text(body,encoding='utf-8')
                return bench.validate({'status':200,'validator':kind},file,200,{})[0]
            oid='a'*40
            commit=dict(oid=oid,url='/cli/cli/commit/'+oid,shortMessageHtmlLink='message')
            for kind,body in [
                    ('tree_commits',json.dumps({'entries':{'README.md':commit}})),
                    ('latest_commit',json.dumps(commit)),
                    ('release_assets','/cli/cli/releases/download/v2.103.3/gh_2.103.3_checksums.txt gh_2.103.3_linux_arm64.tar.gz')]:
                self.assertFalse(errors(kind,body))
                for invalid in ['<html>loading...</html>','{"message":"failed"}','[]','']:
                    self.assertTrue(errors(kind,invalid))
            self.assertTrue(errors('latest_commit',json.dumps(dict(commit,url='/other/repo'))))

    def test_cancellation_is_visible_to_a_separate_cli(self):
        with tempfile.TemporaryDirectory() as folder:
            path=pathlib.Path(folder)/'cancel'
            first,second=bench.CancelFlag(path),bench.CancelFlag(path)
            self.assertFalse(second.is_set())
            first.set()
            self.assertTrue(second.is_set())

    def test_route_order_balances_adjacent_rounds(self):
        self.assertEqual(bench.route_order(['a','b'],0),['a','b'])
        self.assertEqual(bench.route_order(['a','b'],1),['b','a'])
        self.assertEqual(bench.route_order(['a','b','c'],1),['c','b','a'])
    def test_failed_fast_response_cannot_improve_latency(self):
        rows = [dict(case='css',route='baseline',phase='cold',round=1,success=True,seconds=2,bps=10),
                dict(case='css',route='candidate',phase='cold',round=1,success=False,seconds=.001,bps=0,timeout=True)]
        summaries = bench.summary(rows)
        self.assertIsNone(summaries[1]['median_seconds'])
        self.assertEqual(summaries[1]['success_rate'],0)
        comparison = bench.paired(rows)[0]
        self.assertEqual(comparison['valid_pairs'],0)
        self.assertEqual(comparison['candidate_failures'],1)
        self.assertIsNone(comparison['median_speedup'])

    def test_pair_requires_same_round_case_and_phase(self):
        rows = [dict(case='raw',route='baseline',phase='cold',round=1,success=True,seconds=2,bps=10),
                dict(case='raw',route='candidate',phase='warm',round=1,success=True,seconds=1,bps=10)]
        self.assertEqual(bench.paired(rows),[])

    def test_partial_and_wrong_content_are_failures(self):
        with tempfile.TemporaryDirectory() as folder:
            file = pathlib.Path(folder)/'body'
            file.write_bytes(b'error page')
            reasons,_,_ = bench.validate({'status':200,'bytes':100,'sha256':'0'*64},file,200,{})
            self.assertIn('incomplete_or_wrong_length',reasons)
            self.assertIn('sha256_mismatch',reasons)
            reasons,_,_ = bench.validate({'status':206,'range':'0-9','total':20},file,206,{'content-range':'bytes 1-10/20'})
            self.assertIn('content_range_mismatch',reasons)

    def test_final_headers_strip_redirect_and_session_data(self):
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder)/'headers'
            path.write_text('HTTP/1.1 302 Found\nLocation: https://example/?token=secret\n\nHTTP/1.1 200 OK\nSet-Cookie: secret\nETag: "ok"\n\n')
            self.assertEqual(bench.final_headers(path),{'etag':'"ok"'})

    def test_local_server_rejects_foreign_host_and_missing_token(self):
        server = bench.LoopbackServer(('127.0.0.1',0),bench.Handler)
        thread = threading.Thread(target=server.serve_forever,daemon=True); thread.start()
        url = 'http://127.0.0.1:%s'%server.server_port
        client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            for request in [urllib.request.Request(url+'/api/current',headers={'Host':'evil.test'}),
                            urllib.request.Request(url+'/api/run',data=b'{}',method='POST')]:
                with self.assertRaises(urllib.error.HTTPError) as result:
                    client.open(request,timeout=2)
                self.assertEqual(result.exception.code,403)
            with client.open(url+'/api/info',timeout=2) as r:
                self.assertIn('cases',json.load(r))
        finally:
            server.shutdown();server.server_close();thread.join()

    def test_options_bound_workload(self):
        for value in ({'rounds':100},{'timeout':999},{'routes':['unknown']},{'cases':['../secret']}):
            with self.assertRaises(ValueError):
                bench.options(value)

if __name__=='__main__':
    unittest.main()
