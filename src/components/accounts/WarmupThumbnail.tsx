import { useMemo, useState } from "react";
import { useI18n } from "../../i18n/I18nProvider";
import { UtilityDialog } from "../workspace/UtilityDialog";

type WarmupThumbnailProps = { svg: string; date: string; model: string; label: string };

export function WarmupThumbnail({ svg, date, model, label }: WarmupThumbnailProps) {
  const { copy } = useI18n();
  const [open, setOpen] = useState(false);
  const src = useMemo(() => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`, [svg]);
  const title = `${copy.settings.accountWarmup.preview} · ${date}`;
  return (
    <span className="warmupThumbnail" onClick={event => event.stopPropagation()}>
      <button type="button" title={title} aria-haspopup="dialog" onClick={() => setOpen(true)}>
        <img src={src} alt={title} loading="lazy" decoding="async" />
      </button>
      {open && (
        <UtilityDialog
          className="warmupPreviewDialog"
          title={label}
          description={`${title} · ${model}`}
          closeLabel={copy.common.close}
          onClose={() => setOpen(false)}
        >
          <img src={src} alt={title} />
        </UtilityDialog>
      )}
    </span>
  );
}
