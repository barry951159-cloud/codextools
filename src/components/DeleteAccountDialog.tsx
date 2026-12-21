import { useState } from "react";
import { useI18n } from "../i18n/I18nProvider";
import type { AccountSummary } from "../types/app";
import { formatPlan } from "../utils/usage";
import { displayAccountAddress } from "./accounts/accountPresentation";
import { getUiCopy } from "./accounts/accountCopy";
import { UtilityDialog } from "./workspace/UtilityDialog";

type DeleteAccountDialogProps = {
  account: AccountSummary | AccountSummary[] | null;
  deleting: boolean;
  onCancel: () => void;
  onConfirm: (ids: string[]) => void;
};

export function DeleteAccountDialog({
  account,
  deleting,
  onCancel,
  onConfirm,
}: DeleteAccountDialogProps) {
  const { copy, locale } = useI18n();
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  if (!account) return null;
  const text = copy.accountDeleteDialog;
  const batch = Array.isArray(account);
  const all = batch && selected.size === account.length;
  const toggle = (id: string) => {
    const next = new Set(selected);
    if (!next.delete(id)) next.add(id);
    setSelected(next);
  };
  return (
    <UtilityDialog
      role="alertdialog"
      className={batch ? "batchDeleteDialog" : "deleteAccountDialog"}
      title={batch ? text.batchTitle : text.title}
      description={batch ? text.batchDescription : text.description(account.label)}
      closeLabel={copy.common.close}
      onClose={onCancel}
      dismissible={!deleting}
      showClose={false}
      actions={
        <>
          <button
            type="button"
            className="ghost"
            onClick={onCancel}
            disabled={deleting}
          >
            {text.cancel}
          </button>
          <button
            type="button"
            className="danger"
            onClick={() => onConfirm(batch ? [...selected] : [account.id])}
            disabled={deleting || (batch && selected.size === 0)}
          >
            {deleting ? text.deleting : batch ? text.confirmSelected(selected.size) : text.confirm}
          </button>
        </>
      }
    >
      {batch && (
        <fieldset disabled={deleting} className="batchDeleteOptions">
          <label className="batchDeleteAll">
            <input
              type="checkbox"
              checked={all}
              ref={node => { if (node) node.indeterminate = selected.size > 0 && !all; }}
              onChange={() => setSelected(new Set(all ? [] : account.map(item => item.id)))}
            />
            {text.selectAll}
            <span>{selected.size} / {account.length}</span>
          </label>
          <div className="batchDeleteList">
            {account.map(item => {
              const address = displayAccountAddress(item, "");
              return (
                <label key={item.id}>
                  <input type="checkbox" checked={selected.has(item.id)} onChange={() => toggle(item.id)} />
                  <span className="batchDeleteName">
                    {item.label || address}
                    {item.label && address !== item.label && <small>{address}</small>}
                  </span>
                  {item.isCurrent && <strong>{getUiCopy(locale).statusUsing}</strong>}
                  <span>{formatPlan(item.planType || item.usage?.planType, copy.accountCard.planLabels)}</span>
                </label>
              );
            })}
          </div>
        </fieldset>
      )}
    </UtilityDialog>
  );
}
