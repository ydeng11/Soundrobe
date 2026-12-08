// WebDriver executes this read-only function body in the already displayed tab.
const queries = arguments[0];
const page = new URL(location.href);
const unavailable = reason => ({ status: 'unavailable', reason });
if (page.hostname === 'consent.google.com' ||
    (page.hostname === 'www.google.com' && page.pathname.startsWith('/sorry/'))) {
  return unavailable('access_block');
}
if (page.origin !== 'https://www.google.com' || page.pathname !== '/search' ||
    page.searchParams.has('udm') || page.searchParams.has('tbm') ||
    !queries.includes(page.searchParams.get('q'))) return unavailable('no_matching_search');
if (document.querySelector('form[action*="/sorry/"], iframe[src*="recaptcha"], form[action*="consent.google"]')) {
  return unavailable('access_block');
}
const visible = element => {
  for (let node = element; node; node = node.parentElement) {
    const style = getComputedStyle(node);
    if (node.hidden || node.getAttribute('aria-hidden') === 'true' || style.display === 'none' ||
        ['hidden', 'collapse'].includes(style.visibility) || style.opacity === '0' ||
        style.contentVisibility === 'hidden') return false;
  }
  return true;
};
const sections = Array.from(document.querySelectorAll('section,[role="region"],[aria-label="AI Overview"]'))
  .filter(el => visible(el) && (el.getAttribute('aria-label') === 'AI Overview' ||
    Array.from(el.querySelectorAll(':scope > h2,:scope > [role="heading"]')).some(
      heading => visible(heading) && heading.textContent.trim() === 'AI Overview')));
if (sections.length !== 1) return unavailable('no_unique_overview');
const region = sections[0];
const walker = document.createTreeWalker(region, NodeFilter.SHOW_TEXT);
let excerpt = '';
while (walker.nextNode() && excerpt.length < 960) {
  const node = walker.currentNode;
  if (node.parentElement.closest('script,style,button,nav,a,h2,[role="heading"]') ||
      !visible(node.parentElement)) continue;
  excerpt += ' ' + node.textContent.trim().slice(0, 960);
}
const text = excerpt.replace(/\s+/g, ' ').trim().slice(0, 900);
const citations = [...new Set(Array.from(region.querySelectorAll('a[href]')).filter(visible)
  .map(a => { try { return new URL(a.href); } catch { return null; } })
  .filter(u => u && u.protocol === 'https:' && !u.username && !u.password &&
    !/(^|\.)google\.com$/.test(u.hostname)).map(u => u.href))].slice(0, 4);
if (!text || !citations.length) return unavailable('overview_without_attribution');
return { status: 'available', text, citations, query: page.searchParams.get('q') };
