import { z } from 'zod';
import type { ToolDeps, ToolSpec } from './types.js';

const PLAYERS = ['music', 'spotify'] as const;
type Player = (typeof PLAYERS)[number];

/** Lecteur par défaut : réglage `media.player`, sinon Musique. */
function defaultPlayer(deps: ToolDeps): Player {
  const value = deps.settings.get('media.player');
  return PLAYERS.find((p) => p === value) ?? 'music';
}

const controlInput = z.object({
  player: z.enum(PLAYERS).optional().describe("Lecteur ; par défaut celui choisi par l'utilisateur."),
  action: z.enum(['play', 'pause', 'toggle', 'next', 'previous']),
});
type ControlInput = z.infer<typeof controlInput>;

const ACTIONS: Record<ControlInput['action'], string> = {
  play: 'Lecture',
  pause: 'Pause',
  toggle: 'Lecture / pause',
  next: 'Morceau suivant',
  previous: 'Morceau précédent',
};

export function mediaControlTool(deps: ToolDeps): ToolSpec<ControlInput, { player: Player }> {
  return {
    name: 'media_control',
    description: 'Commande la lecture de Musique ou de Spotify : play, pause, toggle, next, previous.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: controlInput,
    summarize: (i) => ACTIONS[i.action],
    async run(i: ControlInput) {
      const player = i.player ?? defaultPlayer(deps);
      await deps.core.request('system.media', { player, action: i.action });
      return { player };
    },
  };
}

const playInput = z.object({ query: z.string().trim().min(1).max(200).describe('Morceau, artiste ou album.') });
type PlayInput = z.infer<typeof playInput>;

export function musicPlayTool(deps: ToolDeps): ToolSpec<PlayInput, { playing: true }> {
  return {
    name: 'music_play',
    description: "Cherche dans la bibliothèque de l'app Musique et lance la lecture (morceau, artiste ou album).",
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: playInput,
    summarize: (i) => `Écouter « ${i.query} »`,
    async run(i: PlayInput) {
      await deps.core.request('system.media', { player: 'music', action: 'playQuery', query: i.query });
      return { playing: true };
    },
  };
}
