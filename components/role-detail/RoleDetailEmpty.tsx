import React from 'react';
import { ArrowLeft } from 'lucide-react';

interface RoleDetailEmptyProps {
  variant: 'not-found' | 'no-data';
  roleName?: string;
  onBack?: () => void;
  onGoRaidManager?: () => void;
}

export const RoleDetailEmpty: React.FC<RoleDetailEmptyProps> = ({
  variant,
  roleName,
  onBack,
  onGoRaidManager,
}) => {
  if (variant === 'not-found') {
    return (
      <div className="flex-1 flex flex-col items-center justify-center py-16 px-6 text-center">
        <p className="text-sm text-muted">该角色已不在账号列表中</p>
        {onBack && (
          <button
            type="button"
            onClick={onBack}
            className="mt-4 inline-flex items-center gap-1.5 rounded-tag border border-base bg-surface px-3 py-1.5 text-sm text-main hover:bg-base/60 transition-colors"
          >
            <ArrowLeft className="w-4 h-4" />
            返回概览
          </button>
        )}
      </div>
    );
  }

  return (
    <div className="flex-1 flex flex-col items-center justify-center py-16 px-6 text-center">
      <p className="text-sm text-main">
        {roleName ? `「${roleName}」` : '这个角色'}还没有任何记录，记录第一笔后这里会热闹起来
      </p>
      {onGoRaidManager && (
        <button
          type="button"
          onClick={onGoRaidManager}
          className="mt-4 inline-flex items-center rounded-tag border border-ds-success-soft bg-ds-success-soft px-3 py-1.5 text-sm font-medium text-ds-success-strong hover:bg-ds-success-soft/80 transition-colors"
        >
          前往副本管理
        </button>
      )}
    </div>
  );
};

export default RoleDetailEmpty;
