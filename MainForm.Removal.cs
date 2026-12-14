sealed partial class MainForm
{
    List<AppRemoval.App> installedApps = [];
    AppRemoval.App? uninstalling;
    List<AppRemoval.Remnant> originalItems = [], remainingItems = [];
    bool removalBusy, watchingRemoval;

    async Task RemovalAction(string action, int index)
    {
        if (removalBusy) return;
        removalBusy = true;
        string status = "";
        try
        {
            if (action == "appProbe")
            {
                if (!watchingRemoval || uninstalling == null || !Visible || AppRemoval.Registered(uninstalling)) return;
                watchingRemoval=false;
                action="appOffer";
            }
            if (action == "appResume" && uninstalling != null)
                status = "Завершите удаление в Windows и проверьте остатки.";
            else if (action is "appList" or "appResume")
            {
                installedApps = await Task.Run(AppRemoval.List);
                watchingRemoval=false;
                uninstalling = null;
                originalItems = remainingItems = [];
            }
            else if ((action is "appUninstall" or "appWindows") && uninstalling == null)
            {
                var app = installedApps[index];
                bool windows=action=="appWindows";
                var wizard=windows ? null : AppRemoval.Resolve(app) ?? throw new IOException("Используйте удаление через Windows.");
                string step = windows ? "Найдите и удалите выбранную программу в параметрах Windows." :
                    $"Запустить удаление программы?\n{wizard!.File}\n{wizard.Arguments}";
                if (MessageBox.Show(this,$"{app.Name}  {app.Version}\n{app.Vendor}\n\n{step}\n\nСохраните важные данные. После удаления Pulse предложит проверить остатки.",
                    "Pulse · Удаление программы", MessageBoxButtons.YesNo, MessageBoxIcon.Warning,
                    MessageBoxDefaultButton.Button2) != DialogResult.Yes) return;
                originalItems = await Task.Run(() => AppRemoval.Find(app,false));
                await Task.Run(() => AppRemoval.Start(app,windows));
                uninstalling = app;
                watchingRemoval=true;
                status = "Завершите удаление. Pulse предложит проверить остатки. Если передумали, нажмите «К списку».";
            }
            else if (uninstalling is { } target)
            {
                if (action=="appOffer" && MessageBox.Show(this,
                    $"Запись «{target.Name}» исчезла из списка программ.\n\nПроверить оставшиеся папки и ключи реестра?\nPulse покажет найденные объекты до удаления.",
                    "Pulse · Поиск остатков", MessageBoxButtons.YesNo,MessageBoxIcon.Question,MessageBoxDefaultButton.Button2)!=DialogResult.Yes)
                {
                    installedApps=await Task.Run(AppRemoval.List);
                    uninstalling=null;
                    originalItems=remainingItems=[];
                    status="Проверка пропущена. Остатки не удалены.";
                    return;
                }
                var chosen = action == "appRemoveItem" ? remainingItems[index] : null;
                remainingItems = [];
                if (chosen != null)
                {
                    string warning = chosen.RegistryEntry ? "Сохранить копию .reg и удалить ключ?" :
                        "Переместить папку целиком в корзину? Она может содержать документы, сохранения и настройки. Отмените операцию, если Windows предлагает окончательное удаление.";
                    if (MessageBox.Show(this,$"{target.Name}\n\n{chosen.Path}\n\n{warning}",
                        "Pulse · Проверка остатков",MessageBoxButtons.YesNo,MessageBoxIcon.Warning,MessageBoxDefaultButton.Button2)==DialogResult.Yes)
                    {
                        if (!originalItems.Contains(chosen) || !(await Task.Run(()=>AppRemoval.Find(target,true))).Contains(chosen))
                            throw new IOException("Объект изменился. Повторите проверку.");
                        if (chosen.RegistryEntry)
                            status = "Копия ключа сохранена в " + await Task.Run(()=>AppRemoval.BackupAndRemove(chosen));
                        else
                        {
                            await Task.Run(()=>AppRemoval.CheckFolder(chosen));
                            await DiskRecycle.Run(chosen.Path,Handle);
                            status = "Папка обработана Windows.";
                        }
                    }
                }
                var current = await Task.Run(()=>AppRemoval.Find(target,true));
                watchingRemoval=false;
                remainingItems = originalItems.Intersect(current).ToList();
                if (status == "") status = remainingItems.Count == 0 ? "Точных совпадений в проверенных местах нет." :
                    "Проверьте каждый путь. Совпадение названия не гарантирует принадлежность программе.";
            }
        }
        catch (OperationCanceledException) { status = "Отменено."; }
        catch (Exception e)
        {
            if (action=="appProbe") { watchingRemoval=false; action="appError"; }
            status = e.Message;
        }
        finally
        {
            removalBusy = false;
            if (!IsDisposed && action!="appProbe") Send(new { type="appRemoval",status,active=uninstalling?.Name,watching=watchingRemoval,
                apps=uninstalling==null ? installedApps.Select(a=>new {a.Name,a.Version,a.Vendor,direct=AppRemoval.SupportsDirect(a),a.User}) : [], items=remainingItems });
        }
    }
}
