/** Code 128 (code set B): printable ASCII, the symbology every wedge scanner reads. */
const PATTERNS = (
	"212222 222122 222221 121223 121322 131222 122213 122312 132212 221213 221312 231212 112232 122132 122231 " +
	"113222 123122 123221 223211 221132 221231 213212 223112 312131 311222 321122 321221 312212 322112 322211 " +
	"212123 212321 232121 111323 131123 131321 112313 132113 132311 211313 231113 231311 112133 112331 132131 " +
	"113123 113321 133121 313121 211331 231131 213113 213311 213131 311123 311321 331121 312113 312311 332111 " +
	"314111 221411 431111 111224 111422 121124 121421 141122 141221 112214 112412 122114 122411 142112 142211 " +
	"241211 221114 413111 241112 134111 111242 121142 121241 114212 124112 124211 411212 421112 421211 212141 " +
	"214121 412121 111143 111341 131141 114113 114311 411113 411311 113141 114131 311141 411131 211412 211214 " +
	"211232 2331112"
).split(" ");

const START_B = 104;
const STOP = 106;

/** Quiet zone required on each side, in modules. */
const QUIET = 10;

/** Symbol values of `text` with start, checksum and stop; null when a character cannot be encoded. */
export function code128Values(text: string): number[] | null {
	if (!/^[ -~]+$/.test(text)) return null;
	const data = [...text].map((c) => c.charCodeAt(0) - 32);
	const check = data.reduce((sum, v, i) => sum + v * (i + 1), START_B) % 103;
	return [START_B, ...data, check, STOP];
}

/** The symbol as an SVG path (1 unit per module, `height` units tall) with quiet zones. */
export function code128Path(
	text: string,
	height = 1,
): { d: string; width: number } | null {
	const values = code128Values(text);
	if (!values) return null;
	let x = QUIET;
	let d = "";
	for (const value of values) {
		[...(PATTERNS[value] ?? "")].forEach((w, i) => {
			const width = Number(w);
			// Even positions are bars, odd positions are spaces.
			if (i % 2 === 0) d += `M${x} 0h${width}v${height}h-${width}z`;
			x += width;
		});
	}
	return { d, width: x + QUIET };
}
