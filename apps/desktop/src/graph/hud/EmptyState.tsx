import fr from '../../i18n/fr.json';

/** The first load found nothing: an invitation to talk with Ifa. */
export function EmptyState() {
  return (
    <div className="graph-cover graph-cover-empty" role="status">
      <p>{fr.graph.empty}</p>
    </div>
  );
}
