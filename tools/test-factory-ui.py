"""Run with Python and Playwright Edge. No service, session or desktop window."""
from pathlib import Path
from playwright.sync_api import sync_playwright

src = Path(__file__).resolve().parents[1] / 'crates'
gui = src / 'canvas-gui/src'
base = (src / 'canvas-core/src/works/rows/dashboard.css').read_text(encoding='utf8')
mount = (gui / 'factory_ui.js').read_text(encoding='utf8')
css = (gui / 'factory_ui.css').read_text(encoding='utf8')
patch = (gui / 'dashboard.js').read_text(encoding='utf8')
screens = {
    'needs': ('Needs you', 'QUEUE', 'ANSWERED TODAY'),
    'health': ('Health', 'WENT WRONG', 'LAST START AND REPAIRS'),
    'goals': ('Goals', 'YOUR GOALS', 'DONE WHEN, WITH PROOF'),
    'round': ('Feedback round', 'READY TO TRY', 'HANDLED WITHOUT YOU'),
    'loops': ('Loops', 'WATCHERS', 'LAST RESULT'),
    'rules': ('Rules & skills', 'RULES', 'SKILLS'),
    'outbox': ('Reports', 'IN YOUR INBOX', 'FILED WITH ITS WORK'),
    'queue': ('Queue', 'WAITING, IN THIS ORDER', 'ON HOLD'),
    'overview': ('Working view', 'RUNNING NOW', 'YOUR REQUESTS'),
}

with sync_playwright() as pw:
    browser = pw.chromium.launch(channel='msedge', headless=True)
    page = browser.new_page(java_script_enabled=False)
    for screen, (title, left, right) in screens.items():
        rows = ''.join(f'<div class="item"><span>◆</span><a href="#">Review chapter {i}</a></div>' for i in range(51))
        page.set_content(f'''<!doctype html><style>{base}</style><main class="detail" data-screen="{screen}" data-frame="a">
          <div class="part"><header class="top"><h1>{title}</h1></header></div>
          <div class="part"><div class="row lead-entry"><span class="actions"><a class="btn ask-lead" href="https://factory.canvas.invalid/a/0">Talk about this</a><a class="btn">Threads</a><a class="btn">+ New thread</a></span></div></div>
          <div class="part"><div class="grid"><section><h2 class="label"><span>{left} 51</span></h2>{rows}</section>
          <section><h2 class="label"><span>{right}</span></h2><div class="row"><span class="muted">Nothing yet</span></div></section></div></div></main>''')
        page.evaluate('css=>('+mount+')(document.querySelector("main"),css)', css)
        if screen == 'needs':
            page.evaluate('document.querySelectorAll(".item")[45].classList.add("chosen")')
            page.evaluate('document.querySelector("main").decorateFactoryPart(document.querySelector(".part:last-child"))')
            page.evaluate('('+patch+')', dict(base='a', next='a', at=0, remove=0, insert=[]))
            assert page.locator('[aria-current=true]').bounding_box()['y'] < 720
        for word in (title, left, right, 'Talk about this', 'Threads', 'New thread'):
            assert word in page.inner_text('body'), (screen, word)
        assert page.inner_text('.count') == '51' and page.inner_text('.empty') == 'Nothing yet'
        for width in (1280, 320):
            page.set_viewport_size(dict(width=width, height=800))
            assert page.evaluate('document.documentElement.scrollWidth <= innerWidth'), screen
            page.evaluate('window.scrollTo(0,900)')
            assert 0 <= page.locator('.ask-lead').bounding_box()['y'] < 165, screen
        change = dict(base='a', next='b', at=2, remove=1, insert=['<div class="part"><h2 class="label"><span>RESULTS 12</span></h2></div>'])
        assert page.evaluate('('+patch+')', change) == 'applied'
        assert page.inner_text('.count') == '12'
        assert page.locator('.ask-lead').get_attribute('href').endswith('/b/0')
    browser.close()
