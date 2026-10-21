import { ToolError, type ToolDeps } from '../../tools/types.js';
import { weatherTool } from '../../tools/weather.js';
import { homeCitySetting } from '../user.js';
import { unavailable, type RecapSource } from './types.js';

/** Today's weather at `user.home_city`, through the step 3 tool: only numbers, Ifa's labels and the owner's city. */
export function weatherSource(deps: ToolDeps): RecapSource {
  const tool = weatherTool(deps);
  return {
    id: 'weather',
    kind: 'network',
    labelFr: 'Météo',
    async collect(_w, ctx) {
      if (homeCitySetting(deps.settings) === null) return unavailable('no_home_city');
      try {
        const w = await tool.run({ day: 'today' }, { turnId: 'recap', callId: 'weather', signal: ctx.signal, taint: { tainted: false, localOnly: false }, conversationId: 'recap' });
        const range = w.min !== null && w.max !== null ? ` : ${Math.round(w.min)} à ${Math.round(w.max)} °C` : '';
        const rain = w.rain !== null ? `, pluie ${w.rain} %` : '';
        return {
          status: 'ok',
          items: [
            {
              sourceId: 'weather',
              externalId: `weather:${w.day}`,
              at: ctx.now,
              kind: 'weather',
              from: null,
              subject: w.place,
              text: `${w.place}${range}, ${w.sky}${rain}`,
              trusted: true,
              category: 'weather',
              weather: w,
            },
          ],
        };
      } catch (e) {
        return unavailable(e instanceof ToolError && (e.code === 'network' || e.code === 'timeout') ? 'offline' : 'error');
      }
    },
  };
}
