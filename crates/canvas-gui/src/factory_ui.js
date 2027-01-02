// Fixed host code. Keep the Rust fragment boundaries and link slots intact.
function factoryUI(root, css) {
    if (!root || root.classList.contains('factory-ui')) return;
    root.classList.add('factory-ui');
    const sheet = document.createElement('style');
    sheet.textContent = css;
    document.head.append(sheet);

    function decorate(part) {
        if (!part.matches('.part') || part.querySelector('.factory-overview, #reading-data')) return;
        const current = part.querySelector('.grid > section:first-child .item.chosen');
        if (current) {
            current.setAttribute('aria-current','true');
            // The part can still be detached. Measure on the host's patch turn.
            part.revealCurrent = () => {
                const list = current.parentElement;
                if (list.scrollHeight <= list.clientHeight) return;
                const top = current.getBoundingClientRect().top - list.getBoundingClientRect().top;
                if (top < 0 || top + current.offsetHeight > list.clientHeight) list.scrollTop += top - list.clientHeight / 3;
            };
        }
        for (const label of part.querySelectorAll('h2.label > span:first-child')) {
            const count = /^(.*\S) (\d+)$/.exec(label.textContent);
            if (!count || label.children.length) continue;
            const badge = document.createElement('span');
            badge.className = 'count';
            badge.textContent = count[2];
            label.replaceChildren(count[1] + ' ', badge);
        }
        for (const row of part.querySelectorAll('.row:only-child, section > .row')) {
            if (row.childElementCount === 1 && row.firstElementChild.matches('span.muted') &&
                /^(nothing|none|no |there (are|is) no )/i.test(row.textContent.trim())) row.classList.add('empty');
        }
    }
    for (const part of root.children) decorate(part);
    root.decorateFactoryPart = decorate;
}
