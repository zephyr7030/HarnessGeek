(() => {
    if (document.querySelector('#b_captcha, #captcha, #b_captcha_container, iframe[src*="captcha"]')) {
        return 'interstitial';
    }
    const results = document.querySelector('#b_results');
    if (!results) return null;

    function text(node, limit) {
        return Array.from((node?.textContent || '').replace(/\s+/g, ' ').trim()).slice(0, limit).join('');
    }

    function destination(link) {
        try {
            let url = new URL(link.href);
            if (['www.bing.com', 'cn.bing.com', 'bing.com'].includes(url.hostname) && url.pathname === '/ck/a') {
                const encoded = url.searchParams.get('u');
                if (!encoded?.startsWith('a1')) return '';
                const bytes = atob(encoded.slice(2).replace(/-/g, '+').replace(/_/g, '/'));
                url = new URL(new TextDecoder().decode(Uint8Array.from(bytes, byte => byte.charCodeAt(0))));
            }
            if (!['https:', 'http:'].includes(url.protocol) || !url.hostname || url.href.length > 2048) return '';
            return url.href;
        } catch (_) {
            return '';
        }
    }

    const found = [];
    const seen = new Set();
    for (const row of results.querySelectorAll('li.b_algo')) {
        const link = row.querySelector('h2 a[href]');
        if (!link) continue;
        const title = text(link, 256);
        const url = destination(link);
        if (!title || !url || seen.has(url)) continue;
        seen.add(url);
        const summary = row.querySelector('.b_caption p, .b_snippet, .b_lineclamp2, .b_lineclamp3, p');
        found.push({title, url, snippet: text(summary, 600)});
        if (found.length === 10) break;
    }
    if (found.length) return found;
    if (results.querySelector('.b_no') && document.readyState === 'complete') return [];
    return null;
})()
