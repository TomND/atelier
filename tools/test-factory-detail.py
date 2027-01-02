"""Run the fixed Factory renderer in a disposable headless browser, without a service."""
from pathlib import Path
from playwright.sync_api import sync_playwright

src = Path(__file__).resolve().parents[1] / 'crates' / 'canvas-gui' / 'src'
with sync_playwright() as driver:
    browser = driver.chromium.launch(channel='msedge')
    page = browser.new_page(viewport={'width': 1440, 'height': 950}, java_script_enabled=False)
    page.on('pageerror', lambda e: print(e))
    page.set_content('<main data-frame="frame"><div id="reading"></div><div class="part"><template id="reading-data"></template></div></main>')
    page.evaluate('css => {const s=document.createElement("style");s.textContent=css;document.head.append(s)}',
                  (src.parent.parent / 'canvas-core/src/works/rows/dashboard.css').read_text(encoding='utf8'))
    render = (src / 'factory_detail.js').read_text(encoding='utf8')
    patch = (src / 'dashboard.js').read_text(encoding='utf8')
    css = (src / 'factory_detail.css').read_text(encoding='utf8')
    data = dict(name='Guide', now=1800000000000, plan=[], asks=[], links={}, home=0, activity=1,
                title='Fix the links', source=1, kind='Request', status='▶ Working', history=[], runs=[],
                proof=[], original='Check **links** <!-- private -->\n{"secret":1}\n<script>bad</script>\nBefore [{"secret":{"x":"}"}}] After',
                summary='Check the guide', done=2, total=4, threads=[], steps=[])

    def paint(**extra):
        page.evaluate('''([d,css]) => {
            const block = document.createElement('template');
            block.id = 'reading-data';
            block.content.textContent = JSON.stringify(d);
            const result = (''' + patch + ''')({base:'frame',next:'frame',at:0,remove:1,insert:['<div class="part">'+block.outerHTML+'</div>']});
            if (result !== 'applied') throw Error(result);
            (''' + render + ''')(document.querySelector('main'),css);
        }''', [data | extra,css])

    def poll():
        page.evaluate("document.querySelector('#reading').refreshWindow()")

    paint()
    assert page.locator('dt').all_text_contents() == ['Summary', 'Status', 'Why', 'What was done', 'Evidence', 'Next']
    assert page.locator('.segments .done').count() == 2
    page.locator('summary').click()
    assert 'private' not in page.inner_text('body') and 'secret' not in page.inner_text('body')
    assert 'Before After' in page.inner_text('body')
    assert not page.locator('script').count()
    glance = dict(nowWork=dict(title='Editor · Checking links',lead=30,link=31),
                  latestInput=dict(title='Fix Setup first',link=32,lead=33),
                  latestOutput=dict(title='Link report',link=34,lead=35),
                  healthLine=dict(title='! Check failed',link=36,lead=37))
    for width in [1440, 760, 320]:
        page.set_viewport_size({'width':width,'height':800})
        paint(**glance)
        for item in glance.values():
            assert item['title'] in page.inner_text('.glance')
            assert page.locator(f'.glance a[href$="/{item["lead"]}"]').is_visible()
        assert page.locator('.glance').bounding_box()['height'] < 230
        assert page.evaluate('document.documentElement.scrollWidth <= innerWidth')
    page.set_viewport_size({'width':1440,'height':950})
    events = [dict(at=data['now']-delta, title='Spell', loop='a', source=2, word=word, text='Check')
              for delta, word in [(90000,'Nothing'), (0,'Failed'), (1000,'Nothing'), (3000,'Unknown'), (86400000,'Nothing')]]
    paint(kind='Activity', events=events)
    assert page.locator('.event').count() == 4 and 'Failed' in page.locator('.event').first.inner_text()
    page.locator('.quiet').first.click()
    poll()
    assert 'All 2 checks' in page.inner_text('.record') and page.locator('.attempts div').count() == 2, ascii(page.inner_text('.record'))
    paint(kind='Activity', events=events + [dict(at=data['now']+1, source=1, title='A request', word='Request')])
    assert page.locator('.event').count() == 4
    page.get_by_text('Show new', exact=False).click()
    poll()
    page.get_by_role('button', name='Asked by you', exact=False).first.press('Space')
    poll()
    assert page.locator('.event').count() == 1
    paint(kind='Activity',key='activity',threadMenu=42,newThread=43,lead=44,events=[dict(at=data['now'],source=1,title='Reserve rig',word='Refused',by='Guide thread',actor=12,session='s1',lead=45,newThread=46)])
    assert 'Guide thread' in page.inner_text('.event') and 'Refused' in page.inner_text('.record')
    assert page.locator('.bar a.primary').get_attribute('href').endswith('/45')
    assert page.locator('.record a[href$="/12"]').count() == 1
    assert page.locator('a[href$="/42"]').inner_text() == 'Threads'
    assert 'New thread' in page.locator('.bar a[href$="/46"]').inner_text()
    page.set_viewport_size({'width':320,'height':800})
    assert page.evaluate('document.documentElement.scrollWidth <= 320')
    page.set_viewport_size({'width':1440,'height':900})
    report = dict(kind='Report', key='report:edition', lead=7, newThread=8, revision=2, title='Broken links by chapter',
                  blocks=[['h','Results'],['p','Six failed. Six failed.'],['table',[['Chapter','Count'],['Setup','6']]]],
                  threads=[dict(id='feedback-1', state='acted', proof='report:new', change=9,
                                passage=dict(start=20,quote='Six failed.'), item=dict(context='Results'),
                                notes=[dict(note=dict(text='Which chapters?')),dict(lead=True,actor=15,by='Editor thread',note=dict(text='Setup.'))])])
    paint(**report)
    assert page.get_by_role('heading',name='Comments').count() == 1
    assert page.locator('.paper table').count() == 1 and 'Revision 2' in page.inner_text('body')
    assert page.locator('.passage').count() == 1 and 'Acted on' in page.inner_text('.thread')
    assert page.locator('.message').count() == 2 and 'View the change' in page.inner_text('.thread')
    assert 'Editor thread' in page.locator('.message a[href$="/15"]').inner_text()
    page.evaluate('''() => {const t=document.querySelector('.paper p').firstChild;
        window.getSelection().setBaseAndExtent(t,0,t,3)}''')
    poll()
    page.wait_for_selector('a[href$="/7?range=8,3"]', timeout=2000)
    assert page.locator('.bar a.primary').get_attribute('href').endswith('/7?range=8,3')
    assert 'Six' in page.inner_text('.bar .excerpt')
    paint(**report)
    assert page.locator('#selection a').first.get_attribute('href').endswith('/7?range=8,3')
    assert page.locator('#selection a').last.get_attribute('href').endswith('/8?range=8,3')
    page.locator('.bar .excerpt').click()
    poll()
    assert '?range=' not in page.locator('.bar a.primary').get_attribute('href')
    page.locator('.section-pick').first.click()
    poll()
    assert '?range=0,' in page.locator('#selection a').first.get_attribute('href')
    assert 'Results' in page.inner_text('.bar .excerpt')
    page.locator('.passage').click()
    poll()
    assert 'Which chapters?' in page.inner_text('.thread.open')
    assert not page.locator('textarea').count()
    report['threads'][0]['passage']['start'] = 2
    paint(**report)
    assert not page.locator('.passage').count() and 'Passage unavailable' in page.inner_text('.thread')
    report['threads'][0]['passage'] = dict(start=0, quote='Results\nSix failed. Six failed.\nChapter\tCount\nSetup\t6')
    paint(**report)
    assert page.locator('.passage').count() == 6 and page.locator('[data-pin]').count() == 1
    assert 'Passage unavailable' not in page.inner_text('.thread')
    paint(**(report | dict(key='report:long',blocks=[['h','Findings']]+[['p','A long paragraph. '*40]]*50)))
    page.evaluate('window.scrollTo(0,2000)')
    assert page.locator('.bar').bounding_box()['y'] == 0
    assert '?range=' not in page.locator('.bar a.primary').get_attribute('href')
    page.set_viewport_size({'width':320,'height':750})
    assert page.locator('.bar').bounding_box()['height'] < 170
    for width in [320, 1440]:
        page.set_viewport_size({'width':width,'height':800})
        paint(kind='Activity',key=f'long-{width}',events=[dict(at=data['now']-i*60000,source=1,title=f'Update {i}',word='Run',lead=100+i) for i in range(100)])
        page.locator('.event').nth(55).evaluate('el => el.scrollIntoView({block:"center"})')
        page.locator('.event').nth(55).click()
        poll()
        assert 'Update 55' in page.inner_text('.record')
        assert page.locator('.bar a.primary').get_attribute('href').endswith('/155')
        assert page.locator('.record').bounding_box()['y'] >= page.locator('.bar').bounding_box()['height']
        assert page.locator('.record').bounding_box()['y'] < 400
        if width == 320:
            page.get_by_text('Back to update',exact=False).click()
            poll()
            assert 0 < page.locator('.event.selected').bounding_box()['y'] < 650
    browser.close()
