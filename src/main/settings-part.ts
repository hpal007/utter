/** Which section of Settings is being read, by how far the page is scrolled. */

/** The index of the section read with the page scrolled to `top`, of at most `most`. `titles` is
 * how far each section's title is scrolled to come to the page's top. The last titles may be past
 * `most` and never get there: they share what is left to scroll after the last that does, the last
 * one at the very end, so each is come to in turn. */
export function sectionRead(titles: number[], top: number, most: number): number {
  const reached = titles.filter((title) => title <= most).length;
  const from = titles[reached - 1] ?? 0;
  let at = 0;
  titles.forEach((title, index) => {
    const comes = index < reached ? title : from + ((most - from) * (index - reached + 1)) / (titles.length - reached);
    // With nothing to scroll, the page is at its start, not its end. A pixel, for a rounded scroll.
    if (top + 1 >= comes && (index < reached || most > 0)) at = index;
  });
  return at;
}
