"""Run the fixed Factory renderer in a disposable headless browser, without a service."""
from pathlib import Path
from playwright.sync_api import sync_playwright

src = Path(__file__).resolve().parents[1] / 'crates' / 'canvas-gui' / 'src'
with sync_playwright() as driver:
    browser = driver.chromium.launch(channel='msedge')
    page = browser.new_page(viewport={'width': 1440, 'height': 950})
    page.set_content('<main data-frame="frame"><div id="reading"></div></main>')
    page.add_style_tag(path=src.parent.parent / 'canvas-core/src/works/rows/dashboard.css')
    page.add_style_tag(path=src / 'factory_detail.css')
    render = (src / 'factory_detail.js').read_text(encoding='utf8')
    data = dict(name='Guide', now=1800000000000, plan=[], asks=[], links={}, home=0, activity=1,
                title='Fix the links', source=1, kind='Request', status='▶ Working', history=[], runs=[],
                proof=[], original='Check **links** <!-- private -->\n{"secret":1}\n<script>bad</script>',
                summary='Check the guide', done=2, total=4, threads=[], steps=[])

    def paint(**extra):
        page.evaluate('d => {document.querySelector("#reading").dataset.page=JSON.stringify(d); (' + render + ')(document.querySelector("main"))}', data | extra)

    paint()
    assert page.locator('dt').all_text_contents() == ['Summary', 'Status', 'Why', 'What was done', 'Evidence', 'Next']
    assert page.locator('.segments .done').count() == 2
    page.locator('summary').click()
    assert 'private' not in page.inner_text('body') and 'secret' not in page.inner_text('body')
    assert not page.locator('script').count()
    events = [dict(at=data['now']-delta, title='Spell', loop='a', source=2, word=word, text='Check')
              for delta, word in [(90000,'Nothing'), (0,'Failed'), (1000,'Nothing'), (3000,'Unknown'), (86400000,'Nothing')]]
    paint(kind='Activity', events=events)
    assert page.locator('.event').count() == 4 and 'Failed' in page.locator('.event').first.inner_text()
    page.locator('.quiet').first.click()
    assert 'All 2 checks' in page.inner_text('.record') and page.locator('.attempts div').count() == 2
    paint(kind='Activity', events=events + [dict(at=data['now']+1, source=1, title='A request', word='Request')])
    assert page.locator('.event').count() == 4
    page.get_by_text('Show new', exact=False).click()
    page.get_by_role('button', name='Asked by you', exact=False).first.click()
    assert page.locator('.event').count() == 1
    page.set_viewport_size({'width':320,'height':800})
    assert page.evaluate('document.documentElement.scrollWidth <= 320')
    browser.close()
