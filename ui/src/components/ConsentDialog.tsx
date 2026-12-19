import React from "react";

export interface ConsentDialogProps {
  open: boolean;
  title: string;
  description: string;
  actionLabel: string;
  onConfirm: () => void;
  onCancel: () => void;
}

/**
 * Explicit user-consent confirmation modal for destructive operations
 * (spec.md 2.4, 7.3, 11.7, 12.9).
 */
export const ConsentDialog: React.FC<ConsentDialogProps> = ({
  open,
  title,
  description,
  actionLabel,
  onConfirm,
  onCancel,
}) => {
  if (!open) {
    return null;
  }

  return (
    <div
      className="atlas-modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="atlas-consent-title"
    >
      <div className="atlas-modal atlas-col">
        <h3 id="atlas-consent-title" style={{ margin: 0 }}>
          {title}
        </h3>
        <p className="atlas-muted" style={{ margin: 0 }}>
          {description}
        </p>
        <div className="atlas-row" style={{ justifyContent: "flex-end", marginTop: 8 }}>
          <button type="button" className="atlas-btn" onClick={onCancel}>
            Cancel
          </button>
          <button type="button" className="atlas-btn atlas-btn-danger" onClick={onConfirm}>
            {actionLabel}
          </button>
        </div>
      </div>
    </div>
  );
};
