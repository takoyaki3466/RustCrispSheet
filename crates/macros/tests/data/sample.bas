Option Explicit

' 月ごとの売上を合計する
Sub 月次集計()
    Dim ws As Worksheet, i As Long, 合計 As Double
    On Error GoTo 失敗
    Application.ScreenUpdating = False
    Set ws = ThisWorkbook.Worksheets("売上")
    For i = 2 To ws.Cells(ws.Rows.Count, 1).End(xlUp).Row
        If ws.Cells(i, 1).Value = "" Then Exit For
        Select Case ws.Cells(i, 2).Value
            Case "東京", "大阪"
                合計 = 合計 + ws.Cells(i, 3).Value
            Case Is > 100
                ws.Cells(i, 4).Value = "確認"
                Do While 合計 > 100
                    合計 = 合計 / 2
                Loop
            Case Else
                ws.Rows(i).Hidden = True
        End Select
    Next i
    If 合計 > 1000 Then
        結果を書く 合計
    Else
        MsgBox "合計が小さいです"
    End If
    Exit Sub
失敗:
    MsgBox "失敗しました：" & Err.Description
End Sub

Private Sub 結果を書く(ByVal x As Double)
    With ThisWorkbook.Worksheets(1)
        .Range("F1").Value = x
        .Range("F1").Font.Bold = True
    End With
End Sub
