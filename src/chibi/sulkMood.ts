import type { MoodState } from '../types';

export function isDissatisfied(mood: MoodState | null | undefined): boolean {
  if (!mood || mood.fatigue > 80) return false;
  if (mood.primary_emotion === 'anger') {
    return mood.primary_intensity > 0.55 && (mood.valence < 0 || mood.stress >= 60);
  }
  return mood.secondary_emotion === 'anger' && mood.valence <= -0.2
    && mood.negative_affect > mood.positive_affect && mood.stress >= 45;
}
