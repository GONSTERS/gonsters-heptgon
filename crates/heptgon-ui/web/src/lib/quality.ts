import { reasonText } from './connections';
import { plain } from './format';
import { t } from './i18n';
import type { Lang } from './prefs.svelte';
import type { PointValue } from './types';

/** The quality of a value in words. `current`: whether a good value is how things are now. */
export function qualityText(p: PointValue, current: boolean, lang: Lang): string {
  if (!p.quality) return t('not_read');
  if (p.quality === 'good') return t(current ? 'quality_good' : 'quality_past');
  const known = p.quality === 'bad' || p.quality === 'uncertain';
  const word = known ? t(`quality_${p.quality as 'bad' | 'uncertain'}`) : plain(p.quality);
  return p.reason ? `${word}, ${reasonText(p.reason, lang)}` : word;
}
