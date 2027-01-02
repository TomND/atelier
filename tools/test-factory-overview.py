"""Exercise the fixed host renderer with a large anonymous board (Playwright)."""
from pathlib import Path
import html
import json
from playwright.sync_api import sync_playwright

src = Path(__file__).resolve().parents[1] / 'crates/canvas-gui/src'
script = (src / 'factory_overview.js').read_text(encoding='utf8')
patch = (src / 'dashboard.js').read_text(encoding='utf8')
css = (src / 'factory_overview.css').read_text(encoding='utf8')
data = dict(name='Guide', key='guide', now=1800000000000, state='Running', lead=0, working=1,
            requests=[dict(id=str(i), words=f'Check {i} <script>', title=f'Item {i}', state='Working' if not i else 'Not started',
                           origin='owner' if i < 5 else 'factory' if i < 20 else 'imported', channel='Board',
                           at_ms=1800000000000-i, last='Checked links', next='Review', rank=i+1, why='Queue order', ask=2)
                      for i in range(2450)],
            runs=[dict(id='run', stage='Check', agent='Reader', request='0', title='Check links', live=3, state='running')],
            outputs=[dict(title='Link report', kind='report', requests=['0'], open=4, ask=5, review='0')],
            needs=[dict(title='Publish?', reason='Public access', request='0', open=6, ask=7)], wrong=[])
with sync_playwright() as pw:
    browser = pw.chromium.launch(channel='msedge', headless=True)
    page = browser.new_page(viewport={'width': 1600, 'height': 960})
    page.set_content('<meta http-equiv="Content-Security-Policy" content="script-src \'none\'"><style>'+css+'</style><main data-frame="test"></main>')
    def mount():
        part = '<div class="part"><div class="factory-overview"></div><template data-overview>'+html.escape(json.dumps(data))+'</template></div>'
        change = dict(base='test',next='test',at=0,remove=page.locator('.part').count(),insert=[part])
        assert page.evaluate(f'(d)=>({patch})(d,{script})', change) == 'applied'
    mount()
    for label in ['Working overview', 'Your asks', 'Newest first', 'Priorities', 'Order across all sources',
                  'Now', 'Active agents', 'Outputs', 'Waiting for your review', 'Recent results', 'Needs you',
                  'Found by the factory', 'Imported', 'Talk to lead', 'Check links', 'Reader', 'Publish?']:
        assert label.lower() in page.locator('body').inner_text().lower(), label
    assert page.locator('.ask:visible').count() == 3 and not page.locator('script').count()
    assert page.locator('.grid').evaluate('e=>getComputedStyle(e).gridTemplateColumns.split(" ").length') == 3
    page.get_by_text('Found by the factory', exact=False).first.click()
    assert page.locator('.rank').first.inner_text() == '6'
    assert 'outside this filter' in page.locator('body').inner_text()
    page.locator('.tab').nth(1).click()
    page.locator('input[type=search]').fill('Check 12 ')
    mount()
    assert page.locator('input[type=search]').input_value() == 'Check 12 '
    assert page.locator('.ledger.row').count() == 1
    page.get_by_text('Clear filter').first.click()
    assert 0 < page.locator('.ledger.row').count() <= 30
    page.locator('.tab').first.click()
    page.locator('.ask').first.get_by_text('Open request →').click()
    assert page.locator('dialog').is_visible() and 'Link report' in page.locator('dialog').inner_text()
    page.keyboard.press('Escape')
    for width in (1100, 760, 320):
        page.set_viewport_size({'width': width, 'height': 800})
        assert page.evaluate('document.documentElement.scrollWidth <= innerWidth'), width
    page.set_viewport_size({'width':1440,'height':900})
    data.update(health=8,order=['outputs','requests'],labels={'requests':'Assignments <draft>'},limits={'requests':1})
    data['runs'].append(dict(data['runs'][0],id='second',agent='Editor'))
    mount()
    assert page.locator('.grid h2').all_text_contents() == ['Outputs','Assignments <draft>','Priorities','Now']
    assert page.locator('.ask:visible').count() == 1 and not page.locator('draft').count()
    assert page.locator('.agent').count() == 2 and not page.locator('.agent .agent').count()
    assert 'Publish?' in page.inner_text('body') and 'WENT WRONG' in page.inner_text('body')
    page = browser.new_page(java_script_enabled=False, viewport={'width': 1280, 'height': 820})
    page.set_content('<style>'+css+'</style><main data-frame="test"></main>')
    mount()
    def poll():
        page.evaluate('document.querySelector(".factory-overview").refreshWindow()')
    page.get_by_text('Found by the factory', exact=False).first.click()
    poll()
    assert page.locator('.rank').first.inner_text() == '6'
    page.locator('.tab').nth(1).click()
    poll()
    page.locator('input[type=search]').fill('Check 12 ')
    poll()
    assert page.locator('.ledger.row').count() == 1
    page.locator('.tab').first.click()
    poll()
    page.get_by_text('Clear filter').first.click()
    poll()
    assert page.locator('.agent').count() == 2
    browser.close()
