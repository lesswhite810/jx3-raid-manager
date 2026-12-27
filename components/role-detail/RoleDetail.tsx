import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Account, BaizhanRecord, Raid, RaidRecord, Season, TrialPlaceRecord } from '../../types';
import { db } from '../../services/db';
import type { RoleEquipmentDetail } from '../../services/equipmentLibrary';
import { useRoleDetailData } from '../../hooks/useRoleDetailData';
import {
  resolvePeriodStartTime,
  toRecordTimestamp,
  type RoleStatsPeriod,
} from '../../utils/roleDetailUtils';
import { getSeasonStartTimeMs } from '../../utils/cooldownManager';
import { FORCE_NAME_TO_ID } from '../../utils/sectConfig';
import { calculateTrialFlipStats } from '../../utils/trialFlipStats';
import type { EquipmentLike } from '../../utils/recordLookupUtils';
import { toast } from '../../utils/toastManager';

import { RoleDetailHeader } from './RoleDetailHeader';
import { RoleDetailEmpty } from './RoleDetailEmpty';
import { RoleEquipmentPanel } from './RoleEquipmentPanel';
import { RoleIncomeSummary } from './RoleIncomeSummary';
import { RoleIncomeTrendChart } from './RoleIncomeTrendChart';
import { RoleIncomeSources } from './RoleIncomeSources';
import { RoleRaidProgress } from './RoleRaidProgress';
import { RoleRareDrops } from './RoleRareDrops';
import { RoleTrialSummary } from './RoleTrialSummary';
import {
  RoleRecordList,
  type RoleRecordFlowFilter,
  type RoleRecordKindFilter,
} from './RoleRecordList';

import { AddRecordModal } from '../AddRecordModal';
import { RoleRecordsModal } from '../RoleRecordsModal';
import { TrialFlipStatsModal } from '../TrialFlipStatsModal';

export interface RoleDetailProps {
  roleId: string;
  accountId: string;
  accounts: Account[];
  records: RaidRecord[];
  baizhanRecords: BaizhanRecord[];
  trialRecords: TrialPlaceRecord[];
  raids: Raid[];
  equipments: EquipmentLike[];
  gameDirectory: string;
  statsPeriod: RoleStatsPeriod;
  onStatsPeriodChange: (period: RoleStatsPeriod) => void;
  onBack: () => void;
  onEditRecord: (record: RaidRecord) => void;
  onEditBaizhanRecord?: (record: BaizhanRecord) => void;
  onDeleteRecord: (recordId: string, isBaizhan?: boolean, isTrial?: boolean) => Promise<void> | void;
  onRefreshRecords?: () => Promise<void> | void;
  onOpenConfig?: () => void;
  onGoRaidManager?: () => void;
}

interface ResolvedRole {
  account: Account;
  role: Account['roles'][number];
}

const findRole = (accounts: Account[], roleId: string, accountId: string): ResolvedRole | null => {
  if (!Array.isArray(accounts)) return null;
  const directAccount = accounts.find(account => account.id === accountId);
  const directRole = directAccount?.roles.find(role => role.id === roleId);
  if (directAccount && directRole) {
    return { account: directAccount, role: directRole };
  }
  for (const account of accounts) {
    const role = Array.isArray(account.roles) ? account.roles.find(item => item.id === roleId) : undefined;
    if (role) return { account, role };
  }
  return null;
};

interface RoleDetailContentProps extends RoleDetailProps {
  resolved: ResolvedRole;
}

const PERIOD_LABELS: Record<RoleStatsPeriod, string> = {
  week: '本周',
  season: '本赛季',
  all: '全部',
};

const RoleDetailContent: React.FC<RoleDetailContentProps> = ({
  records,
  baizhanRecords,
  trialRecords,
  raids,
  equipments,
  gameDirectory,
  statsPeriod,
  onStatsPeriodChange,
  onBack,
  onEditRecord,
  onEditBaizhanRecord,
  onDeleteRecord,
  onRefreshRecords,
  onOpenConfig,
  onGoRaidManager,
  resolved,
}) => {
  const { account, role } = resolved;

  const [currentSeason, setCurrentSeason] = useState<Season | null>(null);
  const [equipmentScore, setEquipmentScore] = useState<number | null>(null);
  const [flowFilter, setFlowFilter] = useState<RoleRecordFlowFilter>('all');
  const [kindFilter, setKindFilter] = useState<RoleRecordKindFilter>('all');
  const [recordsModalRaid, setRecordsModalRaid] = useState<Raid | null>(null);
  const [addRecordRaid, setAddRecordRaid] = useState<Raid | null>(null);
  const [showFlipStats, setShowFlipStats] = useState(false);
  const recordListRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    let cancelled = false;
    db.getCurrentSeason()
      .then(season => {
        if (!cancelled) setCurrentSeason(season);
      })
      .catch(() => {
        if (!cancelled) setCurrentSeason(null);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    setEquipmentScore(null);
  }, [role.id]);

  const seasonValid = Boolean(
    currentSeason && Number.isFinite(getSeasonStartTimeMs(currentSeason.startDate))
  );
  const availablePeriods: RoleStatsPeriod[] = seasonValid
    ? ['week', 'season', 'all']
    : ['week', 'all'];
  const effectivePeriod: RoleStatsPeriod = availablePeriods.includes(statsPeriod)
    ? statsPeriod
    : 'week';
  const periodStartTime = useMemo(
    () => resolvePeriodStartTime(effectivePeriod, currentSeason),
    [effectivePeriod, currentSeason]
  );
  const periodLabel = PERIOD_LABELS[effectivePeriod];

  const {
    allRoleRaidRecords,
    allRoleBaizhanRecords,
    allRoleTrialRecords,
    countedTrialRecords,
    income,
    sources,
    weeklyTrend,
    rareDrops,
    trialSummary,
  } = useRoleDetailData({
    records,
    baizhanRecords,
    trialRecords,
    roleId: role.id,
    accountId: account.id,
    roleName: role.name,
    server: role.server,
    periodStartTime,
  });

  const roleWithStatus = useMemo(() => ({
    id: role.id,
    name: role.name,
    server: role.server,
    region: role.region,
    sect: role.sect || '',
    accountId: account.id,
    accountName: account.accountName,
  }), [role, account]);

  const lastRecordTime = useMemo(() => {
    const timestamps = [
      ...allRoleRaidRecords.map(record => toRecordTimestamp(record.date)),
      ...allRoleBaizhanRecords.map(record => toRecordTimestamp(record.date)),
      ...allRoleTrialRecords.map(record => toRecordTimestamp(record.date)),
    ].filter((value): value is number => typeof value === 'number' && Number.isFinite(value));
    return timestamps.length > 0 ? Math.max(...timestamps) : null;
  }, [allRoleRaidRecords, allRoleBaizhanRecords, allRoleTrialRecords]);

  const trialFlipStats = useMemo(
    () => calculateTrialFlipStats(allRoleTrialRecords),
    [allRoleTrialRecords]
  );

  const forceId = role.sect ? FORCE_NAME_TO_ID[role.sect] : undefined;

  const handleEquipmentLoaded = useCallback((detail: RoleEquipmentDetail) => {
    const suits = Array.isArray(detail.suits) ? detail.suits : [];
    const wornSuit = suits[detail.wornSuit - 1] ?? suits[0];
    if (!wornSuit) {
      setEquipmentScore(null);
      return;
    }
    const score = wornSuit.authoritativeScore > 0
      ? wornSuit.authoritativeScore
      : wornSuit.computedScore;
    setEquipmentScore(typeof score === 'number' && Number.isFinite(score) && score > 0 ? score : null);
  }, []);

  const scrollToRecords = useCallback(() => {
    window.requestAnimationFrame(() => {
      recordListRef.current?.scrollIntoView({ behavior: 'smooth', block: 'start' });
    });
  }, []);

  const handleSelectIncomeType = useCallback((filter: RoleRecordFlowFilter) => {
    setKindFilter('all');
    setFlowFilter(filter);
    scrollToRecords();
  }, [scrollToRecords]);

  const handleSelectSource = useCallback((source: 'raid' | 'baizhan' | 'trial') => {
    setFlowFilter('all');
    setKindFilter(source);
    scrollToRecords();
  }, [scrollToRecords]);

  const handleAddRaidRecord = async (recordData: Partial<RaidRecord>) => {
    try {
      await db.addRecord(recordData as RaidRecord);
      toast.success('记录添加成功');
      await onRefreshRecords?.();
    } catch (error) {
      console.error('添加记录失败:', error);
      toast.error('添加记录失败，请重试');
    }
  };

  const isAnyModalOpen = Boolean(recordsModalRaid || addRecordRaid || showFlipStats);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      if (isAnyModalOpen) return;
      if (typeof document !== 'undefined' && document.querySelector('[role="dialog"], .fixed.inset-0')) return;
      onBack();
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [isAnyModalOpen, onBack]);

  const hasAnyRecord =
    allRoleRaidRecords.length > 0 ||
    allRoleBaizhanRecords.length > 0 ||
    allRoleTrialRecords.length > 0;
  const hasScrapsRecords = income.scrapsValue > 0 || income.scrapsExpense > 0;
  const hasRareDrops = rareDrops.total > 0;
  const hasTrialSummary = trialSummary.hasRecords;
  const displayName = role.name;
  const displayServer = role.server;

  return (
    <div className="flex-1 min-h-0 flex flex-col gap-5">
      <RoleDetailHeader
        role={role}
        account={account}
        equipmentScore={equipmentScore ?? role.equipmentScore}
        statsPeriod={effectivePeriod}
        availablePeriods={availablePeriods}
        onStatsPeriodChange={onStatsPeriodChange}
        onBack={onBack}
        refreshing={false}
        lastRecordTime={lastRecordTime}
      />

      {!hasAnyRecord ? (
        <RoleDetailEmpty
          variant="no-data"
          roleName={displayName}
          onGoRaidManager={onGoRaidManager}
        />
      ) : (
        <div className="flex-1 min-h-0 overflow-y-auto pr-1 space-y-5">
          <RoleEquipmentPanel
            key={role.id}
            gameDirectory={gameDirectory}
            roleName={role.name}
            serverName={role.server}
            forceId={forceId}
            martial={role.martial}
            onOpenConfig={onOpenConfig}
            onLoaded={handleEquipmentLoaded}
          />

          <div className="grid grid-cols-1 md:grid-cols-12 gap-5 items-start">
            <section className="md:col-span-5 bg-surface rounded-card border border-base p-4">
              <h3 className="text-sm font-bold text-main">收支概览</h3>
              <div className="mt-3">
                <RoleIncomeSummary
                  income={income}
                  hasScrapsRecords={hasScrapsRecords}
                  onSelectType={handleSelectIncomeType}
                />
              </div>
            </section>
            <div className="md:col-span-7">
              <RoleIncomeTrendChart
                data={weeklyTrend}
                roleName={displayName}
                periodLabel={periodLabel}
                showHistoryHint={effectivePeriod !== 'all'}
              />
            </div>
          </div>

          <div className="grid grid-cols-1 md:grid-cols-12 gap-5 items-stretch">
            <div className="md:col-span-4">
              <RoleIncomeSources sources={sources} onSelectSource={handleSelectSource} />
            </div>
            <div className="md:col-span-8">
              <RoleRaidProgress
                roleId={role.id}
                accountId={account.id}
                raids={raids}
                records={allRoleRaidRecords}
                seasonId={currentSeason?.id}
                onOpenRecords={raid => setRecordsModalRaid(raid)}
                onAddRecord={raid => setAddRecordRaid(raid)}
              />
            </div>
          </div>

          {(hasRareDrops || hasTrialSummary) && (
            <div className="grid grid-cols-1 md:grid-cols-12 gap-5 items-stretch">
              {hasRareDrops && (
                <div className={hasTrialSummary ? 'md:col-span-4' : 'md:col-span-12'}>
                  <RoleRareDrops counts={rareDrops} />
                </div>
              )}
              {hasTrialSummary && (
                <div className={hasRareDrops ? 'md:col-span-8' : 'md:col-span-12'}>
                  <RoleTrialSummary
                    summary={trialSummary}
                    periodTrialRecords={countedTrialRecords}
                    equipments={equipments}
                    periodLabel={periodLabel}
                    onOpenFlipStats={() => setShowFlipStats(true)}
                  />
                </div>
              )}
            </div>
          )}

          <div ref={recordListRef} className="scroll-mt-4">
            <RoleRecordList
              records={allRoleRaidRecords}
              baizhanRecords={allRoleBaizhanRecords}
              trialRecords={allRoleTrialRecords}
              flowFilter={flowFilter}
              kindFilter={kindFilter}
              onFlowFilterChange={setFlowFilter}
              onKindFilterChange={setKindFilter}
              refreshing={false}
              onEditRecord={onEditRecord}
              onEditBaizhanRecord={onEditBaizhanRecord}
              onDeleteRecord={onDeleteRecord}
            />
          </div>
        </div>
      )}

      {recordsModalRaid && (
        <RoleRecordsModal
          isOpen
          onClose={() => setRecordsModalRaid(null)}
          role={roleWithStatus}
          records={records}
          raid={recordsModalRaid}
          isAdmin={true}
          onEditRecord={onEditRecord}
          onRefreshRecords={onRefreshRecords ? () => { void onRefreshRecords(); } : undefined}
        />
      )}

      {addRecordRaid && (
        <AddRecordModal
          isOpen
          onClose={() => setAddRecordRaid(null)}
          onSubmit={handleAddRaidRecord}
          raid={addRecordRaid}
          role={roleWithStatus}
        />
      )}

      <TrialFlipStatsModal
        isOpen={showFlipStats}
        onClose={() => setShowFlipStats(false)}
        roleName={displayName}
        server={displayServer}
        records={allRoleTrialRecords}
        stats={trialFlipStats}
      />
    </div>
  );
};

export const RoleDetail: React.FC<RoleDetailProps> = props => {
  const resolved = findRole(props.accounts, props.roleId, props.accountId);
  if (!resolved) {
    console.warn('角色详情：目标角色已不在账号列表中', props.roleId);
    return <RoleDetailEmpty variant="not-found" onBack={props.onBack} />;
  }
  return <RoleDetailContent {...props} resolved={resolved} />;
};

export default RoleDetail;
