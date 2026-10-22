// The app icon at 128 px, drawn at 22–48 px: sharp on Retina screens.
import appIcon from '../../src-tauri/icons/128x128.png';
import fr from '../i18n/fr.json';

/** Sizes of the lockup: the setup header, the settings sidebar, « À propos » (icon side and wordmark height, px). */
const SIZES = { header: { icon: 22, word: 18 }, sidebar: { icon: 24, word: 20 }, about: { icon: 48, word: 38 } } as const;
/** The wordmark's box in font units (100 = the font size): « ıfa » on a baseline at 100. */
/** The wordmark's letters after the ı: the brand, never translated. */
const TAIL = 'fa';
const BOX = { x: 0, y: 18, w: 122, h: 86 } as const;

/**
 * The brand lockup (logo C): the Chapelet app icon and a lowercase « ifa » in the heavy rounded system face,
 * the i without its dot and crowned by two short brass strokes, a Du mark. One file, so the style changes here.
 */
export function BrandMark({ size }: { size: keyof typeof SIZES }) {
  const s = SIZES[size];
  return (
    <span className="ui-brand" role="img" aria-label={fr.brand.name}>
      <img src={appIcon} width={s.icon} height={s.icon} alt="" draggable={false} />
      <svg className="ui-brand-word" height={s.word} width={(s.word * BOX.w) / BOX.h} viewBox={`${BOX.x} ${BOX.y} ${BOX.w} ${BOX.h}`} aria-hidden="true">
        {/* Where the i's dot is in the system rounded face (0.58–0.76 em), centred on the stem, as two strokes: a tréma. */}
        <rect className="ui-brand-du" x={1} y={24} width={8.5} height={18} rx={4} />
        <rect className="ui-brand-du" x={18} y={24} width={8.5} height={18} rx={4} />
        {/* U+0131, the dotless i. */}
        <text x={14} y={100} textAnchor="middle">
          {'\u0131'}
        </text>
        <text x={27} y={100} textLength={92}>
          {TAIL}
        </text>
      </svg>
    </span>
  );
}
