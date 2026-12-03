# Shows one test notification with two buttons, for Spike K's runs.
# Windows PowerShell 5.1 only (it needs the WinRT type loader):
#   powershell.exe -NoProfile -File spikes\uiaccess\toast.ps1
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml(@'
<toast duration="long">
  <visual><binding template="ToastGeneric">
    <text>Hootkey spike K</text>
    <text>A test notification for the uiAccess spike.</text>
  </binding></visual>
  <actions>
    <action content="One" arguments="one"/>
    <action content="Two" arguments="two"/>
  </actions>
</toast>
'@)
# Windows PowerShell's own app ID, so no app needs registering.
$app = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($app).Show([Windows.UI.Notifications.ToastNotification]::new($xml))
